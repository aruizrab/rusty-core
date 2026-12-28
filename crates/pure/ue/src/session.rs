//! What protects the messages of a phone, and how it gets new keys: authentication and
//! security mode control (TS 24.501 §5.4.1 and §5.4.2). The network can start both
//! during a registration and later.

use alloc::vec::Vec;
use core::time::Duration;

use rusty_core_codec::{
    eap,
    nas::{
        Algorithm, AuthenticationChallenge, AuthenticationFailure, AuthenticationRequest,
        AuthenticationResponse, DeregistrationRequest, GmmCause, IdentityRequest, IdentityType,
        Message as Nas, NasContainer, OpenError, Pdu, ProtectError, SecurityContext,
        SecurityHeader, SecurityModeCommand, SecurityModeComplete, SecurityModeReject, Side,
        UeSecurityCapability,
    },
    sbi::Challenge,
};
use rusty_core_crypto::{
    NasAlgorithm,
    key::{KAmf, ResStar},
};
use rusty_core_node::TimerId;
use serde::{Deserialize, Serialize};

use crate::{
    Ctx, Event, Phone, Timer,
    authentication::{self, Answer, EapReaction},
};

/// How long T3520 runs (TS 24.501 §10.2).
const CHALLENGE_TIMEOUT: Duration = Duration::from_secs(15);
/// How long T3516 runs (TS 24.501 §10.2).
const ANSWER_LIFETIME: Duration = Duration::from_secs(30);
/// After so many refused challenges in a row, the network counts as not genuine
/// (TS 24.501 §5.4.1.2.4.5 and §5.4.1.3.7).
const MAX_REFUSED: u8 = 3;

/// 5G-EA0 and 128-5G-EA2 for ciphering, and 128-5G-IA2 for integrity. The phone
/// does not claim the algorithms that are not implemented.
pub(crate) const CAPABILITY: UeSecurityCapability = UeSecurityCapability::nr(0xA0, 0x20);

/// How the messages of one connection are protected.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Session {
    /// T3520. It runs after the phone refused a challenge.
    challenge_due: Option<TimerId>,
    /// How many challenges in a row the phone refused.
    refused: u8,
    /// The last answer to a challenge, in case the same one comes again.
    answered: Option<Answered>,
    /// The key derivation functions that the network offered with EAP-AKA', until the
    /// authentication is over.
    offered: Option<Vec<u16>>,
    /// The keys of the last challenge that it answered, until they are used.
    new_keys: Option<NewKeys>,
    /// The keys of the last connection, which protected the request. The network has
    /// not shown yet that it has them too.
    old_security: Option<Security>,
    /// Protects all messages, once the network started that.
    security: Option<Security>,
    /// Whether a message could not be sent because no count was left. The keys are gone
    /// then.
    used_up: bool,
    /// Whether the phone waits for the network to let it go.
    is_leaving: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Answered {
    reply: Reply,
    /// T3516, after which the phone forgets the answer.
    lifetime: TimerId,
}

/// A challenge, and what the phone said to it.
#[derive(Clone, Debug, Serialize, Deserialize)]
enum Reply {
    FiveGAka {
        rand: [u8; 16],
        #[serde(with = "rusty_core_crypto::key::exposed")]
        res_star: ResStar,
    },
    Eap {
        request: eap::Packet,
        response: eap::Packet,
    },
}

impl Reply {
    /// What the phone says to the same challenge again.
    fn to(&self, challenge: &AuthenticationChallenge) -> Option<AuthenticationResponse> {
        match (self, challenge) {
            (Self::FiveGAka { rand, .. }, AuthenticationChallenge::FiveGAka(again))
                if *rand == again.rand =>
            {
                Some(self.response())
            }
            (Self::Eap { request, .. }, AuthenticationChallenge::Eap(again))
                if request == again =>
            {
                Some(self.response())
            }
            _ => None,
        }
    }

    fn response(&self) -> AuthenticationResponse {
        match self {
            Self::FiveGAka { res_star, .. } => {
                AuthenticationResponse::ResStar(*res_star.as_bytes())
            }
            Self::Eap { response, .. } => AuthenticationResponse::Eap(response.clone()),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct NewKeys {
    /// The number of the key set, ngKSI.
    key_set: u8,
    #[serde(with = "rusty_core_crypto::key::exposed")]
    k_amf: KAmf,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Security {
    /// The number of the key set, ngKSI.
    pub(crate) key_set: u8,
    ciphering: NasAlgorithm,
    pub(crate) context: SecurityContext,
}

/// What is left to do after a message of the network.
pub(crate) enum Outcome {
    /// Nothing.
    Done,
    /// The phone answered the network, and waits for what comes next.
    Answered,
    /// The phone refused a challenge, and waits for another one.
    Refused,
    /// The phone refused so many challenges that the network is not genuine.
    NotGenuine,
    /// The message is about something else.
    Other(Nas),
}

impl Session {
    /// For a connection that starts with a message that these keys protect.
    pub(crate) fn new(old_security: Option<Security>) -> Self {
        Self {
            old_security,
            ..Self::default()
        }
    }

    pub(crate) const fn is_protected(&self) -> bool {
        self.security.is_some()
    }

    /// The number of the keys that the phone has.
    pub(crate) fn key_set(&self) -> Option<u8> {
        let security = self.security.as_ref().or(self.old_security.as_ref());
        security.map(|security| security.key_set)
    }

    /// The phone asked the network to let it go.
    pub(crate) const fn expect_deregistration_accept(&mut self) {
        self.is_leaving = true;
    }

    /// The keys that the phone has.
    pub(crate) const fn keys(&mut self) -> Option<&mut Security> {
        match &mut self.security {
            Some(security) => Some(security),
            None => self.old_security.as_mut(),
        }
    }

    pub(crate) const fn is_used_up(&self) -> bool {
        self.used_up
    }

    /// Ends what is under way, and returns the keys that the phone has.
    pub(crate) fn end(mut self, ctx: &mut Ctx<'_>) -> Option<Security> {
        self.settle(ctx);
        self.security.or(self.old_security)
    }

    /// Drops everything but the keys in use, because the network is content with them.
    pub(crate) fn settle(&mut self, ctx: &mut Ctx<'_>) {
        self.stop_waiting_for_challenge(ctx);
        self.forget_answer(ctx);
        self.refused = 0;
        self.offered = None;
        self.new_keys = None;
    }

    fn stop_waiting_for_challenge(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(timer) = self.challenge_due.take() {
            ctx.cancel_timer(timer);
        }
    }

    pub(crate) fn forget_answer(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(answered) = self.answered.take() {
            ctx.cancel_timer(answered.lifetime);
        }
    }

    /// Whether the phone has keys with this number, which a challenge must not replace.
    fn has_key_set(&self, key_set: u8) -> bool {
        let mut in_use = self.security.iter().chain(&self.old_security);
        in_use.any(|security| security.key_set == key_set)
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
            Nas::ServiceReject(reject) => !matches!(
                reject.cause,
                GmmCause::NotAuthorizedForCag | GmmCause::PlmnNotAllowedAtLocation
            ),
            // To a phone that is switched off, nobody sends it.
            Nas::DeregistrationAccept(_) => self.is_leaving,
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
            // The network repeats the command, or goes on with the keys of the last
            // registration. Counting goes on, because the keys stay the same.
            let current = self.security.as_ref().or(self.old_security.as_ref());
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
    /// Reads what the network sent, and deals with all that is about keys.
    ///
    /// `request` is the request of the registration that is under way, without
    /// protection. `is_served` says whether the gNB has a key for the phone already.
    pub(crate) fn receive(
        &mut self,
        session: &mut Session,
        request: Option<&[u8]>,
        is_served: bool,
        octets: &[u8],
        ctx: &mut Ctx<'_>,
    ) -> Outcome {
        if let Ok(Pdu::Protected(envelope)) = Pdu::decode(octets)
            && envelope.header() == SecurityHeader::IntegrityNewContext
        {
            // It is not ciphered. `check` finds out whether it is authentic.
            let command = Nas::decode(envelope.payload()).ok();
            return self.start_security(session, request, is_served, command.as_ref(), octets, ctx);
        }
        match self.read(session, octets, ctx) {
            Some(Nas::AuthenticationRequest(challenge)) => {
                self.answer_challenge(session, &challenge, ctx)
            }
            Some(other) => Outcome::Other(other),
            None => Outcome::Done,
        }
    }

    /// Reads a message, if it can be read and the phone may act on it. Otherwise
    /// deals with that.
    fn read(&mut self, session: &mut Session, octets: &[u8], ctx: &mut Ctx<'_>) -> Option<Nas> {
        let is_protected = matches!(Pdu::decode(octets), Ok(Pdu::Protected(_)));
        let opened = if let Some(security) = &mut session.security {
            security.context.open(octets)
        } else if is_protected {
            let Some(mut security) = session.old_security.take() else {
                // There are no keys yet to check it with.
                ctx.emit(|| Event::Untrusted);
                return None;
            };
            // An authentic answer shows that the network has the keys. From then on,
            // everything is protected with them (§4.4.2.5).
            let opened = security.context.open(octets);
            if opened == Err(OpenError::NotAuthentic) {
                session.old_security = Some(security);
                ctx.emit(|| Event::Untrusted);
                return None;
            }
            let ciphering = security.ciphering;
            ctx.emit(|| Event::Secured { ciphering });
            session.security = Some(security);
            opened
        } else {
            match Nas::decode(octets) {
                Ok(message) if !session.may_be_unprotected(&message) => {
                    ctx.emit(|| Event::Untrusted);
                    return None;
                }
                decoded => decoded.map_err(OpenError::Decode),
            }
        };
        opened
            .map_err(|error| {
                if let Some(answer) = error.answer() {
                    self.send(answer, session, ctx);
                }
                ctx.emit(|| match error {
                    OpenError::Decode(error) => Event::Undecodable(error),
                    _ => Event::Untrusted,
                });
            })
            .ok()
    }

    /// TS 24.501 §5.4.1.2.2, §5.4.1.2.4.5, §5.4.1.3.3, §5.4.1.3.6 and §5.4.1.3.7.
    fn answer_challenge(
        &mut self,
        session: &mut Session,
        request: &AuthenticationRequest,
        ctx: &mut Ctx<'_>,
    ) -> Outcome {
        let AuthenticationRequest {
            key_set,
            abba,
            challenge,
        } = request;
        let key_set = key_set.id();
        if session.has_key_set(key_set) {
            let cause = GmmCause::NgksiAlreadyInUse;
            let failure = AuthenticationFailure { cause, auts: None };
            return self.refuse(session, failure, Event::ChallengeRefused(cause), ctx);
        }
        // The network did not get the answer. The SIM would not take the challenge a
        // second time.
        if let (Some(answered), Some(new_keys)) = (&session.answered, &mut session.new_keys)
            && let Some(response) = answered.reply.to(challenge)
        {
            new_keys.key_set = key_set;
            self.send(response, session, ctx);
            return Outcome::Answered;
        }
        match challenge {
            AuthenticationChallenge::FiveGAka(challenge) => {
                self.answer_5g_aka(session, key_set, challenge, abba, ctx)
            }
            AuthenticationChallenge::Eap(packet) => {
                self.answer_eap(session, key_set, packet, abba, ctx)
            }
        }
    }

    fn answer_5g_aka(
        &mut self,
        session: &mut Session,
        key_set: u8,
        challenge: &Challenge,
        abba: &[u8],
        ctx: &mut Ctx<'_>,
    ) -> Outcome {
        match authentication::answer(&mut self.sim, self.supi, self.network, challenge, abba) {
            Ok(Answer { res_star, k_amf }) => {
                let rand = challenge.rand;
                let reply = Reply::FiveGAka { rand, res_star };
                self.accept_challenge(session, reply, NewKeys { key_set, k_amf }, ctx)
            }
            Err(failure) => {
                let refused = Event::ChallengeRefused(failure.cause);
                self.refuse(session, failure, refused, ctx)
            }
        }
    }

    fn answer_eap(
        &mut self,
        session: &mut Session,
        key_set: u8,
        request: &eap::Packet,
        abba: &[u8],
        ctx: &mut Ctx<'_>,
    ) -> Outcome {
        let mut offered = session.offered.take();
        let (sim, supi, network) = (&mut self.sim, self.supi, self.network);
        let reaction = authentication::react(sim, supi, network, request, abba, &mut offered);
        let outcome = match reaction {
            EapReaction::Accept { response, k_amf } => {
                let request = request.clone();
                let reply = Reply::Eap { request, response };
                self.accept_challenge(session, reply, NewKeys { key_set, k_amf }, ctx)
            }
            EapReaction::Refuse { response, reason } => {
                let refused = Event::EapChallengeRefused(reason);
                let response = AuthenticationResponse::Eap(response);
                self.refuse(session, response, refused, ctx)
            }
            // The phone goes on waiting for the same as before.
            EapReaction::Respond(response) => {
                self.send(AuthenticationResponse::Eap(response), session, ctx);
                Outcome::Done
            }
            EapReaction::Ignore => {
                ctx.emit(|| Event::Untrusted);
                Outcome::Done
            }
        };
        session.offered = offered;
        outcome
    }

    /// Answers a challenge of the genuine network.
    fn accept_challenge(
        &mut self,
        session: &mut Session,
        reply: Reply,
        new_keys: NewKeys,
        ctx: &mut Ctx<'_>,
    ) -> Outcome {
        session.settle(ctx);
        session.new_keys = Some(new_keys);
        let response = reply.response();
        session.answered = Some(Answered {
            reply,
            lifetime: ctx.set_timer(ANSWER_LIFETIME, Timer::AnswerLifetime),
        });
        self.send(response, session, ctx);
        ctx.emit(|| Event::NetworkAuthenticated);
        Outcome::Answered
    }

    /// Refuses a challenge (§5.4.1.2.4.5 and §5.4.1.3.7).
    fn refuse(
        &mut self,
        session: &mut Session,
        message: impl Into<Nas>,
        refused: Event,
        ctx: &mut Ctx<'_>,
    ) -> Outcome {
        session.stop_waiting_for_challenge(ctx);
        session.forget_answer(ctx);
        session.refused += 1;
        self.send(message, session, ctx);
        ctx.emit(|| refused);
        if session.refused == MAX_REFUSED {
            return Outcome::NotGenuine;
        }
        session.challenge_due = Some(ctx.set_timer(CHALLENGE_TIMEOUT, Timer::Challenge));
        Outcome::Refused
    }

    /// Answers a message that only a Security Mode Command may look like. `command`
    /// is `None` if it cannot be read.
    fn start_security(
        &mut self,
        session: &mut Session,
        request: Option<&[u8]>,
        is_served: bool,
        command: Option<&Nas>,
        octets: &[u8],
        ctx: &mut Ctx<'_>,
    ) -> Outcome {
        let checked = match command {
            Some(Nas::SecurityModeCommand(command)) => session.check(command, octets),
            Some(_) => {
                ctx.emit(|| Event::Untrusted);
                return Outcome::Done;
            }
            None => Err(GmmCause::SecurityModeRejectedUnspecified),
        };
        match checked {
            Ok(security) => {
                let ciphering = security.ciphering;
                // The command may be a repeated one for the keys in use. Then the
                // new ones still wait for theirs.
                let key_set = security.key_set;
                let new_keys = (session.new_keys).take_if(|keys| keys.key_set == key_set);
                if new_keys.is_some() {
                    session.offered = None;
                }
                session.old_security = None;
                session.security = Some(security);
                session.stop_waiting_for_challenge(ctx);
                session.forget_answer(ctx);
                // The first request had no protection, or none that the network could
                // check, so it goes again (§4.4.6, §5.4.2.3).
                let container = request.map(|request| NasContainer(Vec::from(request)));
                self.send(SecurityModeComplete { container }, session, ctx);
                if let Some(security) = &session.security {
                    let k_amf = new_keys.map(|keys| keys.k_amf);
                    self.secured_with(k_amf, &security.context, is_served);
                }
                ctx.emit(|| Event::Secured { ciphering });
                Outcome::Answered
            }
            Err(cause) => {
                // Protected as before the command (§5.4.2.5).
                self.send(SecurityModeReject { cause }, session, ctx);
                ctx.emit(|| Event::SecurityRefused(cause));
                Outcome::Done
            }
        }
    }

    /// Sends a request to leave again. If the network did not react to the first message of
    /// the connection, the request goes in the way of such a message.
    pub(crate) fn send_or_start_with(
        &mut self,
        request: DeregistrationRequest,
        session: &mut Session,
        ctx: &mut Ctx<'_>,
    ) {
        match &mut session.old_security {
            Some(security) if session.security.is_none() => {
                match security.context.protect_initial(request) {
                    Ok(octets) => self.send_nas(octets, ctx),
                    Err(error) => {
                        session.old_security = None;
                        session.used_up = true;
                        ctx.emit(|| Event::NotSent(error));
                    }
                }
            }
            _ => self.send(request, session, ctx),
        }
    }

    /// Sends a message to the core, protected if there are keys for that.
    ///
    /// If no count is left for that, the phone forgets the keys, and its connection has to
    /// end (§4.4.3.5).
    pub(crate) fn send(
        &mut self,
        message: impl Into<Nas>,
        session: &mut Session,
        ctx: &mut Ctx<'_>,
    ) {
        let message = message.into();
        let octets = match &mut session.security {
            Some(security) => security.context.protect(&message),
            None => message.encode().map_err(ProtectError::Encode),
        };
        match octets {
            Ok(octets) => self.send_nas(octets, ctx),
            Err(error) => {
                if error == ProtectError::CountsUsedUp {
                    session.security = None;
                    session.used_up = true;
                }
                ctx.emit(|| Event::NotSent(error));
            }
        }
    }
}
