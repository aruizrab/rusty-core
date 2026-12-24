//! Finds out who a phone is, and starts to protect its messages: identification,
//! authentication and security mode control (TS 24.501 §5.4).

use alloc::vec::Vec;

use rusty_core_codec::{
    nas::{
        self, Algorithm, AuthenticationRequest, GmmCause, KeySet, MobileIdentity, NasContainer,
        SecurityContext, SecurityModeCommand, Side,
    },
    ngap::{AmfUeNgapId, CauseNas},
    sbi::{
        self, SupiOrSuci,
        nausf::{self, Answer, Authenticate, Authentication, Confirm},
    },
};
use rusty_core_crypto::key::{HresStar, KAmf, KGnb, KSeaf, ResStar};
use rusty_core_node::Ctx;
use rusty_core_types::{Snssai, Suci, Supi};

use crate::{
    Amf, Event, Failure,
    phones::{Keys, Request, Step},
    registration::registration_asked_for,
};

/// Says that the keys are bound to no particular feature (TS 33.501 §A.7.1).
const ABBA: [u8; 2] = [0, 0];

impl Amf {
    /// Takes the answer to an Identity Request (§5.4.3.4).
    pub(crate) fn receive_identity(
        &mut self,
        id: AmfUeNgapId,
        octets: &[u8],
        request: Request,
        ctx: &mut Ctx<'_, Self>,
    ) {
        match self.read(id, octets, ctx) {
            Some(nas::Message::IdentityResponse(response)) => match response.identity {
                Some(MobileIdentity::Suci(suci)) => self.authenticate(id, suci, request, ctx),
                _ => self.reject(id, GmmCause::UeIdentityCannotBeDerived, None, ctx),
            },
            other => self.keep_waiting(id, other.as_ref(), Step::Identity(request), ctx),
        }
    }

    /// Asks the home network for a challenge (TS 33.501 §6.1.2).
    pub(crate) fn authenticate(
        &mut self,
        id: AmfUeNgapId,
        suci: Suci,
        request: Request,
        ctx: &mut Ctx<'_, Self>,
    ) {
        self.phones.set_step(id, Step::Challenge(request));
        let operation = Authenticate {
            identity: SupiOrSuci::Suci(suci),
            serving_network: self.config.guami.plmn.into(),
        };
        let question = sbi::Request {
            id: self.phones.ask(id),
            operation,
        };
        self.ask_ausf(nausf::Message::Authenticate(question), ctx);
    }

    /// Passes the challenge on to the phone (TS 24.501 §5.4.1.3.2).
    pub(crate) fn challenge(
        &mut self,
        id: AmfUeNgapId,
        request: Request,
        authentication: Authentication,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let message = AuthenticationRequest {
            key_set: new_key_set(&request),
            abba: ABBA.to_vec(),
            rand: authentication.challenge.rand,
            autn: authentication.challenge.autn,
        };
        let step = Step::Answer {
            request,
            authentication,
        };
        self.phones.set_step(id, step);
        self.send_plain(id, message, ctx);
    }

    /// Takes the answer to a challenge, checks it, and lets the home network check it
    /// too (TS 33.501 §6.1.3.2.0, steps 9 and 10).
    pub(crate) fn receive_answer(
        &mut self,
        id: AmfUeNgapId,
        octets: &[u8],
        request: Request,
        authentication: Authentication,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let context = authentication.context;
        match self.read(id, octets, ctx) {
            Some(nas::Message::AuthenticationResponse(response)) => {
                let res_star = ResStar::from_bytes(response.res_star);
                let hres_star = HresStar::derive(&authentication.challenge.rand, &res_star);
                // Compares in constant time.
                if hres_star == authentication.hxres_star {
                    self.phones.set_step(id, Step::Confirmation(request));
                    let answer = Answer::ResStar(res_star);
                    self.confirm(id, Confirm { context, answer }, ctx);
                } else {
                    self.authentication_failed(id, context, ctx);
                }
            }
            // The phone does not believe that its home network asks. It gave a SUCI, so
            // a wrong temporary identity cannot be the reason, and it is refused
            // (TS 24.501 §5.4.1.3.7 c). That a sequence number can be repaired is not
            // implemented.
            Some(nas::Message::AuthenticationFailure(_)) => {
                self.authentication_failed(id, context, ctx);
            }
            other => {
                let step = Step::Answer {
                    request,
                    authentication,
                };
                self.keep_waiting(id, other.as_ref(), step, ctx);
            }
        }
    }

    /// Refuses a phone that gave no valid answer, and tells the home network.
    fn authentication_failed(
        &mut self,
        id: AmfUeNgapId,
        context: nausf::AuthCtxId,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let answer = Answer::None;
        self.confirm(id, Confirm { context, answer }, ctx);
        self.reject_authentication(id, ctx);
    }

    fn confirm(&mut self, id: AmfUeNgapId, operation: Confirm, ctx: &mut Ctx<'_, Self>) {
        let question = sbi::Request {
            id: self.phones.ask(id),
            operation,
        };
        self.ask_ausf(nausf::Message::Confirm(question), ctx);
    }

    /// Starts to protect the messages of a phone that proved who it is
    /// (TS 24.501 §5.4.2.2).
    pub(crate) fn secure(
        &mut self,
        id: AmfUeNgapId,
        request: Request,
        k_seaf: &KSeaf,
        supi: Supi,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Ok(k_amf) = KAmf::derive(k_seaf, &supi.without_prefix(), &ABBA) else {
            // Impossible, because a SUPI is short.
            return self.reject(id, GmmCause::ProtocolErrorUnspecified, None, ctx);
        };
        ctx.emit(|| Event::Authenticated(id));
        // This is the same phone, so its older connection is of no use any more
        // (§5.5.1.2.8 f).
        if let Some(old) = self.phones.authenticated(id, supi) {
            self.release(old, CauseNas::NormalRelease, ctx);
        }

        let ciphering = self.config.ciphering;
        let mut security = SecurityContext::new(Side::Network, &k_amf, ciphering);
        let command = SecurityModeCommand {
            ciphering: ciphering.into(),
            integrity: Algorithm::Aes,
            key_set: new_key_set(&request),
            replayed_capability: request.capability.clone(),
            resend_request: request.resend,
        };
        self.send_protected(id, command, &mut security, ctx);
        let step = Step::SecurityMode {
            request,
            k_amf,
            security,
        };
        self.phones.set_step(id, step);
    }

    /// Takes the answer to a Security Mode Command.
    pub(crate) fn receive_security_mode(
        &mut self,
        id: AmfUeNgapId,
        octets: &[u8],
        mut request: Request,
        k_amf: KAmf,
        mut security: SecurityContext,
        ctx: &mut Ctx<'_, Self>,
    ) {
        // A phone that refuses the command does not use its keys either
        // (§4.4.4.3, §5.4.2.5).
        if let Ok(nas::Message::SecurityModeReject(reject)) = nas::Message::decode(octets) {
            let reason = Failure::SecurityModeRefused(reject.cause);
            ctx.emit(|| Event::NotRegistered { phone: id, reason });
            self.release(id, CauseNas::Unspecified, ctx);
            return;
        }
        let message = self.open(id, octets, &mut security, ctx);
        let Some(nas::Message::SecurityModeComplete(complete)) = message else {
            let step = Step::SecurityMode {
                request,
                k_amf,
                security,
            };
            return self.keep_waiting(id, message.as_ref(), step, ctx);
        };

        // The whole request, which replaces the first one (§5.4.2.4).
        match complete.container {
            Some(container) => match whole_request(&container) {
                Ok(slices) => request.slices = slices,
                Err(cause) => return self.reject(id, cause, Some(&mut security), ctx),
            },
            None if request.resend => {
                let cause = GmmCause::InvalidMandatoryInformation;
                return self.reject(id, cause, Some(&mut security), ctx);
            }
            None => {}
        }
        // The count of the message that was just accepted (TS 33.501 §6.8.1.2.2).
        let count = security.last_received().map_or(0, u32::from);
        let k_gnb = KGnb::derive(&k_amf, count);
        self.register_in_udm(id, request, Keys { security, k_gnb }, ctx);
    }
}

/// Reads the request that a phone sent again under protection. Returns the slices that
/// it asks for, which it must not say without protection (§4.4.6).
fn whole_request(NasContainer(octets): &NasContainer) -> Result<Vec<Snssai>, GmmCause> {
    let invalid = GmmCause::InvalidMandatoryInformation;
    match nas::Message::decode(octets) {
        Ok(nas::Message::RegistrationRequest(request)) => {
            registration_asked_for(&request)?;
            Ok(request.requested_slices.unwrap_or_default())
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
