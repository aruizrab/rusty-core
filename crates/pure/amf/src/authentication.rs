//! Finds out who a phone is, and starts to protect its messages: identification,
//! authentication and security mode control (TS 24.501 §5.4).

use rusty_core_codec::{
    eap,
    nas::{
        self, Algorithm, AuthenticationChallenge, AuthenticationFailure, AuthenticationRequest,
        AuthenticationResponse, EapSuccess, GmmCause, IdentityResponse, KeySet, MobileIdentity,
        NasContainer, RegistrationRequest, SecurityContext, SecurityModeCommand, Side,
    },
    ngap::AmfUeNgapId,
    sbi::{
        self, Challenge, Resynchronization, SupiOrSuci,
        nausf::{self, Answer, Authenticate, Authentication, Confirm, ContinueEap, Method},
    },
};
use rusty_core_crypto::key::{HresStar, KAmf, KSeaf, ResStar};
use rusty_core_node::Ctx;
use rusty_core_types::Supi;

use crate::{
    Amf, Event,
    nas_transport::not_sent,
    phones::{Asked, Earlier, Repaired, Request, Security, Step, Subject},
    refusal::refusal_by_ausf,
    registration::{octets_of, registration_asked_for},
};

/// Says that the keys are bound to no particular feature (TS 33.501 §A.7.1).
const ABBA: [u8; 2] = [0, 0];

impl Amf {
    /// Takes the answer to an Identity Request (§5.4.3.4).
    pub(crate) fn receive_identity(
        &mut self,
        id: AmfUeNgapId,
        response: IdentityResponse,
        request: Request,
        ctx: &mut Ctx<'_, Self>,
    ) {
        match response.identity {
            Some(MobileIdentity::Suci(suci)) => {
                self.authenticate(id, SupiOrSuci::Suci(suci).into(), request, None, ctx);
            }
            _ => self.reject(id, GmmCause::UeIdentityCannotBeDerived, ctx),
        }
    }

    /// Asks the home network for a challenge (TS 33.501 §6.1.2).
    ///
    /// `resynchronization` is what the phone said to the last one, if its sequence number
    /// did not fit.
    pub(crate) fn authenticate(
        &mut self,
        id: AmfUeNgapId,
        subject: Subject,
        request: Request,
        resynchronization: Option<Resynchronization>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let operation = Authenticate {
            identity: subject.identity.clone(),
            serving_network: self.config.guami.plmn.into(),
            resynchronization,
        };
        self.enter(id, Step::Challenge { request, subject }, ctx);
        let question =
            |id| Asked::Nausf(nausf::Message::Authenticate(sbi::Request { id, operation }));
        self.ask(id, self.config.ausf, question, ctx);
    }

    /// Passes the challenge, or whatever else the home network says with EAP, on to the phone
    /// (TS 24.501 §5.4.1.2.2.2 and §5.4.1.3.2).
    pub(crate) fn challenge(
        &mut self,
        id: AmfUeNgapId,
        subject: Subject,
        request: Request,
        authentication: Authentication,
        ctx: &mut Ctx<'_, Self>,
    ) {
        self.send_challenge(id, &request, &authentication, ctx);
        let step = Step::Answer {
            request,
            subject,
            authentication,
        };
        self.enter(id, step, ctx);
    }

    pub(crate) fn send_challenge(
        &mut self,
        id: AmfUeNgapId,
        request: &Request,
        authentication: &Authentication,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let message = AuthenticationRequest {
            key_set: new_key_set(request),
            abba: ABBA.to_vec(),
            challenge: match &authentication.method {
                Method::FiveGAka { challenge, .. } => AuthenticationChallenge::FiveGAka(*challenge),
                Method::Eap(packet) => AuthenticationChallenge::Eap(packet.clone()),
            },
        };
        self.send(id, message, ctx);
    }

    /// Takes the answer to a challenge, checks it with 5G-AKA, and lets the home network check
    /// it too (TS 33.501 §6.1.3.1, step 6, and §6.1.3.2.0, steps 9 and 10).
    pub(crate) fn receive_answer(
        &mut self,
        id: AmfUeNgapId,
        response: AuthenticationResponse,
        mut subject: Subject,
        request: Request,
        authentication: Authentication,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let context = authentication.context;
        match (&authentication.method, response) {
            (
                Method::FiveGAka {
                    challenge,
                    hxres_star,
                },
                AuthenticationResponse::ResStar(res_star),
            ) => {
                let res_star = ResStar::from_bytes(res_star);
                // Compares in constant time.
                if HresStar::derive(&challenge.rand, &res_star) == *hxres_star {
                    subject.earlier.push(Earlier::Answer {
                        rand: challenge.rand,
                        hxres_star: hxres_star.clone(),
                    });
                    let step = Step::Confirmation {
                        request,
                        subject,
                        context,
                    };
                    self.enter(id, step, ctx);
                    let answer = Answer::ResStar(res_star);
                    self.confirm(id, Confirm { context, answer }, ctx);
                } else if subject.answered_with(&res_star) {
                    self.still_wait(id, subject, request, authentication, ctx);
                } else {
                    self.deny(id, &authentication, ctx);
                    self.reject_authentication(id, None, ctx);
                }
            }
            (Method::Eap(asked), AuthenticationResponse::Eap(packet))
                if packet.answers(asked)
                    && !subject.earlier.contains(&Earlier::Eap(packet.clone())) =>
            {
                subject.earlier.push(Earlier::Eap(packet.clone()));
                let step = Step::Confirmation {
                    request,
                    subject,
                    context,
                };
                self.enter(id, step, ctx);
                let packet = Some(packet);
                self.continue_eap(id, ContinueEap { context, packet }, ctx);
            }
            (Method::FiveGAka { .. } | Method::Eap(_), _) => {
                self.still_wait(id, subject, request, authentication, ctx);
            }
        }
    }

    /// The phone answered an older request, or none. The answer that counts can still come.
    fn still_wait(
        &mut self,
        id: AmfUeNgapId,
        subject: Subject,
        request: Request,
        authentication: Authentication,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let step = Step::Answer {
            request,
            subject,
            authentication,
        };
        self.phones.set_step(id, step);
        ctx.emit(|| Event::UnexpectedNas(id));
    }

    /// Takes the refusal of a challenge (TS 24.501 §5.4.1.2.4.5 and
    /// §5.4.1.3.7). Some can be repaired, but
    /// each only once.
    pub(crate) fn receive_refusal(
        &mut self,
        id: AmfUeNgapId,
        failure: &AuthenticationFailure,
        mut subject: Subject,
        mut request: Request,
        authentication: Authentication,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let repaired = request.repaired;
        match (failure.cause, failure.auts, &authentication.method) {
            // The home network corrects the sequence number (f). With EAP, the phone tells
            // that to the home network itself.
            (
                GmmCause::SynchronizationFailure,
                Some(auts),
                &Method::FiveGAka {
                    challenge: Challenge { rand, .. },
                    ..
                },
            ) if !repaired.sequence_number => {
                request.repaired.sequence_number = true;
                subject.earlier.push(Earlier::NotInStep(auts));
                let resynchronization = Some(Resynchronization { rand, auts });
                self.authenticate(id, subject, request, resynchronization, ctx);
            }
            (GmmCause::SynchronizationFailure, Some(auts), _)
                if subject.earlier.contains(&Earlier::NotInStep(auts)) =>
            {
                self.still_wait(id, subject, request, authentication, ctx);
            }
            // The same challenge again, with another number for the keys (e).
            (GmmCause::NgksiAlreadyInUse, _, _) if !repaired.key_set => {
                request.repaired.key_set = true;
                request.old_key_set = Some(new_key_set(&request).id());
                self.challenge(id, subject, request, authentication, ctx);
            }
            // The phone does not believe that its home network asks. The AMF knows who
            // it is from its SUCI or its keys, so a wrong temporary identity cannot be
            // the reason (c and d).
            _ => {
                self.deny(id, &authentication, ctx);
                self.reject_authentication(id, None, ctx);
            }
        }
    }

    /// Tells the home network that the phone gave no valid answer.
    pub(crate) fn deny(
        &mut self,
        id: AmfUeNgapId,
        authentication: &Authentication,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let context = authentication.context;
        match authentication.method {
            Method::FiveGAka { .. } => {
                let answer = Answer::None;
                self.confirm(id, Confirm { context, answer }, ctx);
            }
            Method::Eap(_) => {
                let packet = None;
                self.continue_eap(id, ContinueEap { context, packet }, ctx);
            }
        }
    }

    /// The AUSF cannot say whether the answer of the phone is right. If it does not know the
    /// challenge, it has restarted since. The phone then gets another one, which the network can send
    /// at any time (§5.4.1.3.2).
    pub(crate) fn not_confirmed(
        &mut self,
        id: AmfUeNgapId,
        step: Step,
        error: nausf::Error,
        ctx: &mut Ctx<'_, Self>,
    ) {
        match step {
            Step::Confirmation {
                mut request,
                subject,
                ..
            } if error == nausf::Error::ContextNotFound && !request.repaired.challenge => {
                request.repaired.challenge = true;
                self.authenticate(id, subject, request, None, ctx);
            }
            step => self.refuse(id, &step, refusal_by_ausf(error), ctx),
        }
    }

    fn continue_eap(&mut self, id: AmfUeNgapId, operation: ContinueEap, ctx: &mut Ctx<'_, Self>) {
        let question =
            |id| Asked::Nausf(nausf::Message::ContinueEap(sbi::Request { id, operation }));
        self.ask(id, self.config.ausf, question, ctx);
    }

    fn confirm(&mut self, id: AmfUeNgapId, operation: Confirm, ctx: &mut Ctx<'_, Self>) {
        let question = |id| Asked::Nausf(nausf::Message::Confirm(sbi::Request { id, operation }));
        self.ask(id, self.config.ausf, question, ctx);
    }

    /// Starts to protect the messages of a phone that proved who it is
    /// (TS 24.501 §5.4.2.2). The AUSF says who it is if it was asked with a SUCI. `eap` is what
    /// it says to the phone.
    pub(crate) fn authenticated(
        &mut self,
        id: AmfUeNgapId,
        request: Request,
        k_seaf: &KSeaf,
        supi: Option<Supi>,
        eap: Option<eap::Packet>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(supi) = supi.or_else(|| self.phones.supi(id)) else {
            // Without a SUPI there is no key, although the AMF sent a SUCI.
            return self.reject(id, GmmCause::ProtocolErrorUnspecified, ctx);
        };
        let Ok(k_amf) = KAmf::derive(k_seaf, &supi.without_prefix(), &ABBA) else {
            // Impossible, because a SUPI is short.
            return self.reject(id, GmmCause::ProtocolErrorUnspecified, ctx);
        };
        ctx.emit(|| Event::Authenticated(id));
        let is_first = self.phones.supi(id) != Some(supi) && request.registered.is_none();
        self.report_still_registered(id, supi, is_first, ctx);
        // This is the same phone, so its older connection is of no use any more
        // (§5.5.1.2.8 f).
        if let Some(old) = self.phones.authenticated(id, supi) {
            self.replace(old, ctx);
        }
        self.is_back(id, ctx);
        let context = SecurityContext::new(Side::Network, &k_amf, self.config.ciphering);
        let mut new = Security::new(new_key_set(&request).id(), k_amf, context);
        self.send_security_mode(id, &request, &mut new, eap.as_ref(), ctx);
        self.enter(id, Step::SecurityMode { request, new, eap }, ctx);
    }

    /// Tells a phone to use new keys, which already protect the message itself.
    pub(crate) fn send_security_mode(
        &self,
        id: AmfUeNgapId,
        request: &Request,
        new: &mut Security,
        eap: Option<&eap::Packet>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let command = SecurityModeCommand {
            ciphering: self.config.ciphering.into(),
            integrity: Algorithm::Aes,
            key_set: new_key_set(request),
            replayed_capability: request.capability.clone(),
            resend_request: request.resend,
            eap: eap.map(|packet| EapSuccess {
                packet: packet.clone(),
                abba: ABBA.to_vec(),
            }),
        };
        match new.context.protect(&command.into()) {
            Ok(octets) => {
                self.send_nas(id, octets.into(), ctx);
            }
            Err(error) => not_sent(id, error, ctx),
        }
    }

    /// Takes the answer to a Security Mode Command, which is the first message with the
    /// new keys.
    pub(crate) fn receive_security_mode(
        &mut self,
        id: AmfUeNgapId,
        octets: &[u8],
        mut request: Request,
        mut new: Security,
        eap: Option<eap::Packet>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let complete = match new.context.open(octets) {
            Ok(nas::Message::SecurityModeComplete(complete)) => complete,
            // Only a Security Mode Complete can have this kind of protection.
            Ok(_) => {
                return self
                    .phones
                    .set_step(id, Step::SecurityMode { request, new, eap });
            }
            Err(error) => {
                ctx.emit(|| Event::UnreadableNas { phone: id, error });
                if let Some(answer) = error.answer()
                    && let Ok(octets) = new.context.protect(&answer)
                {
                    self.send_nas(id, octets.into(), ctx);
                }
                return self
                    .phones
                    .set_step(id, Step::SecurityMode { request, new, eap });
            }
        };
        let k_gnb = new.k_gnb();
        self.phones.use_keys(id, new);
        self.phones.change_key(id, k_gnb.clone());
        if let Some(registration) = request.registered.take() {
            let step = Step::Registered {
                request,
                registration,
            };
            return self.enter(id, step, ctx);
        }

        // The whole request, which replaces the first one (§5.4.2.4).
        match complete.container {
            Some(container) => match whole_request(&container) {
                Ok(whole) => {
                    request.whole = octets_of(&whole);
                    request.slices = whole.requested_slices.unwrap_or_default();
                    request.reads_extended_refusals = whole.reads_extended_refusals;
                }
                Err(cause) => return self.reject(id, cause, ctx),
            },
            None if request.resend => {
                return self.reject(id, GmmCause::InvalidMandatoryInformation, ctx);
            }
            None => {}
        }
        self.check_device(id, request, k_gnb, ctx);
    }

    /// Gives a phone new keys if the counters of the old ones get close to their end
    /// (§4.4.3.5). The phone stays registered meanwhile.
    pub(crate) fn renew_keys_if_needed(&mut self, id: AmfUeNgapId, ctx: &mut Ctx<'_, Self>) {
        let Some(supi) = self.phones.supi(id) else {
            return;
        };
        // Another message would be lost for the phone once it has to use new keys.
        if self.phones.activation(id).is_some_and(|it| it.is_some())
            || self.phones.handover(id).is_some()
            || self.phones.path_switch(id).is_some()
        {
            return;
        }
        let security = self.phones.security(id);
        let Some(old) = security.filter(|security| security.context.needs_new_keys()) else {
            return;
        };
        let old_key_set = Some(old.key_set);
        match self.phones.take_step(id) {
            Some(Step::Registered {
                request,
                registration,
            }) => {
                let request = Request {
                    old_key_set,
                    repaired: Repaired::default(),
                    resend: false,
                    registered: Some(registration),
                    ..request
                };
                self.authenticate(id, SupiOrSuci::Supi(supi).into(), request, None, ctx);
            }
            Some(other) => self.phones.set_step(id, other),
            None => {}
        }
    }
}

/// Reads the request that a phone sent again under protection. It can say more than the
/// first one, which had no protection (§4.4.6).
fn whole_request(NasContainer(octets): &NasContainer) -> Result<RegistrationRequest, GmmCause> {
    let invalid = GmmCause::InvalidMandatoryInformation;
    match nas::Message::decode(octets) {
        Ok(nas::Message::RegistrationRequest(request)) => {
            registration_asked_for(&request)?;
            Ok(request)
        }
        Ok(_) => Err(invalid),
        Err(error) => Err(error.cause().unwrap_or(invalid)),
    }
}

/// A number for the new keys, other than that of the keys that the phone still has
/// (§5.4.1.3.2).
fn new_key_set(request: &Request) -> KeySet {
    let number = request.old_key_set.map_or(0, |old| (old + 1) % 7);
    KeySet::native(number).expect("the remainder is at most 6")
}
