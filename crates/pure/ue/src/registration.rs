//! Initial registration (TS 24.501 §5.5.1.2), with the authentication and the
//! security mode control that happen in it (§5.4.1.3 and §5.4.2).

use alloc::vec::Vec;
use core::time::Duration;

use rusty_core_codec::{
    nas::{
        Algorithm, AuthenticationFailure, AuthenticationRequest, AuthenticationResponse, GmmCause,
        IdentityRequest, IdentityType, Message as Nas, MobileIdentity, NasContainer, Pdu,
        RegistrationAccept, RegistrationComplete, RegistrationKind, RegistrationRequest,
        SecurityContext, SecurityHeader, SecurityModeCommand, SecurityModeComplete,
        SecurityModeReject, Side, UeSecurityCapability,
    },
    ngap::{NasPdu, RrcEstablishmentCause},
};
use rusty_core_crypto::{NasAlgorithm, key::KAmf};
use rusty_core_node::TimerId;
use serde::{Deserialize, Serialize};

use crate::{
    Ctx, Event, Failure, Message, Phone, Registered, State, Timer, Uplink,
    authentication::{self, Answer},
};

/// How long T3510 and T3520 run (TS 24.501 §10.2).
const PATIENCE: Duration = Duration::from_secs(15);
/// After so many refused challenges in a row, the network counts as not genuine
/// (TS 24.501 §5.4.1.3.7).
const MAX_REFUSED: u8 = 3;

/// 5G-EA0 and 128-5G-EA2 for ciphering, and 128-5G-IA2 for integrity. The phone
/// does not claim the algorithms that are not implemented.
const CAPABILITY: UeSecurityCapability = UeSecurityCapability::nr(0xA0, 0x20);

/// A registration that is under way.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Registration {
    /// T3510. It stops while T3520 runs.
    answer_due: Option<TimerId>,
    /// T3520. It runs after the phone refused a challenge.
    challenge_due: Option<TimerId>,
    /// How many challenges in a row the phone refused.
    refused: u8,
    /// The keys of the last challenge that it answered, until they are used.
    new_keys: Option<NewKeys>,
    /// Protects all messages, once the network started that.
    security: Option<Security>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct NewKeys {
    /// The number of the key set, ngKSI.
    key_set: u8,
    #[serde(with = "rusty_core_crypto::key::exposed")]
    k_amf: KAmf,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Security {
    key_set: u8,
    ciphering: NasAlgorithm,
    context: SecurityContext,
}

impl Registration {
    fn context(&mut self) -> Option<&mut SecurityContext> {
        self.security.as_mut().map(|security| &mut security.context)
    }

    /// Makes sure that T3510 runs, and T3520 does not.
    fn wait_for_answer(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(timer) = self.challenge_due.take() {
            ctx.cancel_timer(timer);
        }
        self.answer_due
            .get_or_insert_with(|| ctx.set_timer(PATIENCE, Timer::Registration));
    }

    /// Makes sure that neither timer runs.
    fn stop_timers(&mut self, ctx: &mut Ctx<'_>) {
        let timers = [self.answer_due.take(), self.challenge_due.take()];
        for timer in timers.into_iter().flatten() {
            ctx.cancel_timer(timer);
        }
    }

    pub(crate) fn expired(self, timer: Timer, ctx: &mut Ctx<'_>) -> State {
        let failure = match timer {
            Timer::Registration => Failure::NoAnswer,
            Timer::Challenge => Failure::NetworkNotGenuine,
        };
        self.fail(failure, ctx)
    }

    /// Ends the registration. The phone forgets its keys, and with them the
    /// connection.
    pub(crate) fn fail(mut self, failure: Failure, ctx: &mut Ctx<'_>) -> State {
        self.stop_timers(ctx);
        ctx.emit(|| Event::RegistrationFailed(failure));
        State::Deregistered
    }

    /// Whether the phone may act on a message without protection
    /// (TS 24.501 §4.4.4.2).
    ///
    /// Of the causes that do not count then, the codec does not know 81 and 82. It
    /// reads them as an unspecified error.
    fn may_be_unprotected(&self, message: &Nas) -> bool {
        match message {
            Nas::IdentityRequest(IdentityRequest { identity }) => *identity == IdentityType::Suci,
            Nas::AuthenticationRequest(_) => true,
            // Only while the phone waits for what follows a challenge
            // (§5.4.1.3.7, item m).
            Nas::AuthenticationReject(_) => self.new_keys.is_some() || self.challenge_due.is_some(),
            Nas::RegistrationReject(reject) => !matches!(
                reject.cause,
                GmmCause::NotAuthorizedForCag | GmmCause::PlmnNotAllowedAtLocation
            ),
            _ => false,
        }
    }

    /// Checks a Security Mode Command and makes what protects messages from then on
    /// (TS 24.501 §5.4.2.3).
    ///
    /// # Errors
    ///
    /// If the phone has to refuse it, with the cause (§5.4.2.5).
    fn check(&self, command: &SecurityModeCommand, octets: &[u8]) -> Result<Security, GmmCause> {
        const UNSPECIFIED: GmmCause = GmmCause::SecurityModeRejectedUnspecified;

        // `SecurityContext` checks the code with 128-NIA2 and does not look at this.
        if command.integrity != Algorithm::Aes || command.key_set.is_mapped() {
            return Err(UNSPECIFIED);
        }
        let ciphering = NasAlgorithm::try_from(command.ciphering).map_err(|_| UNSPECIFIED)?;
        let key_set = command.key_set.id();
        let new_keys = self.new_keys.as_ref();
        let mut security = if let Some(keys) = new_keys.filter(|keys| keys.key_set == key_set) {
            Security {
                key_set,
                ciphering,
                context: SecurityContext::new(Side::Phone, &keys.k_amf, ciphering),
            }
        } else {
            // The network repeats the command. Counting goes on, because the keys
            // stay the same.
            let current = self.security.as_ref();
            current
                .filter(|security| security.key_set == key_set && security.ciphering == ciphering)
                .cloned()
                .ok_or(UNSPECIFIED)?
        };
        security.context.open(octets).map_err(|_| UNSPECIFIED)?;
        if command.replayed_capability != CAPABILITY {
            return Err(GmmCause::UeSecurityCapabilitiesMismatch);
        }
        Ok(security)
    }
}

impl Phone {
    /// The octets of everything that the phone has to say. All of it may be sent in
    /// the open (TS 24.501 §4.4.6).
    fn request(&self) -> Vec<u8> {
        let request = Nas::from(RegistrationRequest {
            kind: RegistrationKind::Initial,
            follow_on: false,
            key_set: None,
            identity: MobileIdentity::Suci(self.suci.clone()),
            security_capability: Some(CAPABILITY),
            requested_slices: None,
            container: None,
        });
        request
            .encode()
            .expect("a request without lists always fits")
    }

    pub(crate) fn register(&self, ctx: &mut Ctx<'_>) -> Registration {
        let connect = Uplink::Connect {
            cause: RrcEstablishmentCause::MoSignalling,
            nas: NasPdu(self.request()),
        };
        ctx.send(self.gnb, Message::Uplink(connect));
        Registration {
            answer_due: Some(ctx.set_timer(PATIENCE, Timer::Registration)),
            challenge_due: None,
            refused: 0,
            new_keys: None,
            security: None,
        }
    }

    /// Handles what the core sends during a registration.
    pub(crate) fn continue_registration(
        &mut self,
        mut registration: Registration,
        octets: &[u8],
        ctx: &mut Ctx<'_>,
    ) -> State {
        if let Ok(Pdu::Protected(envelope)) = Pdu::decode(octets)
            && envelope.header() == SecurityHeader::IntegrityNewContext
        {
            // It is not ciphered. `check` finds out whether it is authentic.
            let command = Nas::decode(envelope.payload()).ok();
            self.start_security(&mut registration, command.as_ref(), octets, ctx);
            return State::Registering(registration);
        }
        match self.read(&mut registration, octets, ctx) {
            Some(message) => self.handle_message(registration, message, ctx),
            None => State::Registering(registration),
        }
    }

    /// Reads a message, if it can be read and the phone may act on it. Otherwise
    /// deals with that.
    fn read(
        &self,
        registration: &mut Registration,
        octets: &[u8],
        ctx: &mut Ctx<'_>,
    ) -> Option<Nas> {
        if let Some(security) = registration.context() {
            return security
                .open(octets)
                .map_err(|error| self.refuse_unreadable(error, security, ctx))
                .ok();
        }
        if let Ok(Pdu::Protected(_)) = Pdu::decode(octets) {
            // There are no keys yet to check it with.
            ctx.emit(|| Event::Untrusted);
            return None;
        }
        match Nas::decode(octets) {
            Ok(message) if registration.may_be_unprotected(&message) => Some(message),
            Ok(_) => {
                ctx.emit(|| Event::Untrusted);
                None
            }
            Err(error) => {
                if let Some(answer) = error.answer() {
                    self.send(answer, None, ctx);
                }
                ctx.emit(|| Event::Undecodable(error));
                None
            }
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
            Nas::AuthenticationRequest(request) => {
                return self.answer_challenge(registration, &request, ctx);
            }
            Nas::AuthenticationReject(_) => {
                return registration.fail(Failure::AuthenticationRejected, ctx);
            }
            Nas::RegistrationReject(reject) => {
                return registration.fail(Failure::Rejected(reject.cause), ctx);
            }
            Nas::RegistrationAccept(accept) => {
                // Without protection, an accept does not get here.
                if let Some(security) = registration.security.take() {
                    registration.stop_timers(ctx);
                    return State::Registered(self.accepted(&accept, security.context, ctx));
                }
            }
            other => self.handle_any_time(&other, None, registration.context(), ctx),
        }
        State::Registering(registration)
    }

    /// TS 24.501 §5.4.1.3.3, §5.4.1.3.6 and §5.4.1.3.7.
    fn answer_challenge(
        &mut self,
        mut registration: Registration,
        request: &AuthenticationRequest,
        ctx: &mut Ctx<'_>,
    ) -> State {
        let key_set = request.key_set.id();
        let in_use = registration.security.as_ref().map(|s| s.key_set) == Some(key_set);
        let answer = if in_use {
            Err(AuthenticationFailure {
                cause: GmmCause::NgksiAlreadyInUse,
                auts: None,
            })
        } else {
            authentication::answer(&mut self.sim, self.supi, self.network, request)
        };
        match answer {
            Ok(Answer { res_star, k_amf }) => {
                registration.refused = 0;
                registration.new_keys = Some(NewKeys { key_set, k_amf });
                registration.wait_for_answer(ctx);
                let response = AuthenticationResponse {
                    res_star: *res_star.as_bytes(),
                };
                self.send(response, registration.context(), ctx);
                ctx.emit(|| Event::NetworkAuthenticated);
            }
            Err(failure) => {
                registration.stop_timers(ctx);
                registration.refused += 1;
                self.send(failure, registration.context(), ctx);
                ctx.emit(|| Event::ChallengeRefused(failure.cause));
                if registration.refused == MAX_REFUSED {
                    return registration.fail(Failure::NetworkNotGenuine, ctx);
                }
                registration.challenge_due = Some(ctx.set_timer(PATIENCE, Timer::Challenge));
            }
        }
        State::Registering(registration)
    }

    /// Answers a message that only a Security Mode Command may look like. `command`
    /// is `None` if it cannot be read.
    fn start_security(
        &self,
        registration: &mut Registration,
        command: Option<&Nas>,
        octets: &[u8],
        ctx: &mut Ctx<'_>,
    ) {
        let checked = match command {
            Some(Nas::SecurityModeCommand(command)) => registration.check(command, octets),
            Some(_) => {
                ctx.emit(|| Event::Untrusted);
                return;
            }
            None => Err(GmmCause::SecurityModeRejectedUnspecified),
        };
        match checked {
            Ok(security) => {
                let ciphering = security.ciphering;
                // The command may be a repeated one for the keys in use. Then the
                // new ones still wait for theirs.
                let key_set = security.key_set;
                (registration.new_keys).take_if(|keys| keys.key_set == key_set);
                registration.security = Some(security);
                registration.wait_for_answer(ctx);
                // The first request had no protection, so it goes again (§4.4.6).
                let container = Some(NasContainer(self.request()));
                let complete = SecurityModeComplete { container };
                self.send(complete, registration.context(), ctx);
                ctx.emit(|| Event::Secured { ciphering });
            }
            Err(cause) => {
                // Protected as before the command (§5.4.2.5).
                self.send(SecurityModeReject { cause }, registration.context(), ctx);
                ctx.emit(|| Event::SecurityRefused(cause));
            }
        }
    }

    /// TS 24.501 §5.5.1.2.4.
    fn accepted(
        &self,
        accept: &RegistrationAccept,
        mut security: SecurityContext,
        ctx: &mut Ctx<'_>,
    ) -> Registered {
        let guti = accept.guti;
        if guti.is_some() {
            self.send(RegistrationComplete, Some(&mut security), ctx);
        }
        ctx.emit(|| Event::Registered { guti });
        Registered {
            guti,
            security,
            connected: true,
        }
    }
}
