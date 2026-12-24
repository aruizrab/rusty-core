//! Initial registration of a phone (TS 23.502 §4.2.2.2.2, TS 24.501 §5.5.1.2).
//!
//! Each answer that arrives takes the [`Step`] of its phone, which holds what is
//! needed to go on, and puts the next one in its place.

use alloc::vec;

use rusty_core_codec::{
    nas::{
        self, AccessType, Algorithm, DecodeError, GmmCause, GmmStatus, IdentityRequest,
        IdentityType, KeySet, MobileIdentity, OpenError, RegistrationAccept, RegistrationKind,
        RegistrationRequest, UeSecurityCapability,
    },
    ngap::{self, AmfUeNgapId, CauseNas, InitialContextSetupRequest},
    sbi::{
        self,
        nausf::{self, Confirmation},
        nudm::{self, AccessData, GetAccessData, RegisterAmf},
    },
};
use rusty_core_node::Ctx;
use rusty_core_types::Guti;

use crate::{
    Amf, Event, Message,
    n2::send_ngap,
    nas_transport::{self, protect, read_unverified},
    phones::{Keys, Registration, Request, Security, Step},
    refusal::{refusal_by_ausf, refusal_by_udm},
    slices,
};

impl Amf {
    /// Handles the first message of a phone.
    pub(crate) fn start_registration(
        &mut self,
        id: AmfUeNgapId,
        octets: &[u8],
        ctx: &mut Ctx<'_, Self>,
    ) {
        let (request, was_protected) = match read_unverified(octets) {
            Ok((nas::Message::RegistrationRequest(request), was_protected)) => {
                (request, was_protected)
            }
            Ok(_) => {
                ctx.emit(|| Event::UnexpectedNas(id));
                let cause = GmmCause::MessageTypeNotCompatible;
                self.send_plain(id, GmmStatus { cause }, ctx);
                self.release(id, CauseNas::Unspecified, ctx);
                return;
            }
            Err(error) => {
                self.first_message_unreadable(id, octets, error, ctx);
                return;
            }
        };
        if let Some((request, security)) = self.recognize(id, octets, &request, ctx) {
            return self.continue_with_keys(id, request, security, ctx);
        }
        let capability = match self.check_request(&request) {
            Ok(capability) => capability,
            Err(cause) => return self.reject(id, cause, None, ctx),
        };

        // A phone only protects its request if it has keys. The AMF does not have them,
        // or the check failed, so it needs the request again (§4.4.4.3).
        let resend = was_protected || request.container.is_some();
        let kept = Request {
            capability,
            old_key_set: request.key_set.map(KeySet::id),
            slices: request.requested_slices.unwrap_or_default(),
            resend,
        };
        if let MobileIdentity::Suci(suci) = request.identity {
            self.authenticate(id, suci, kept, ctx);
        } else {
            self.phones.set_step(id, Step::Identity(kept));
            let identity = IdentityType::Suci;
            self.send_plain(id, IdentityRequest { identity }, ctx);
        }
    }

    /// Finds the phone that has the temporary identity in a request, and checks with its
    /// keys that the request is its own (§4.4.2.5, §4.4.6). Returns the whole request and
    /// the keys.
    ///
    /// If the check fails, the phone has to be authenticated. What is known about it stays,
    /// because the request may come from someone else (§4.4.4.3).
    fn recognize(
        &mut self,
        id: AmfUeNgapId,
        octets: &[u8],
        readable: &RegistrationRequest,
        ctx: &mut Ctx<'_, Self>,
    ) -> Option<(RegistrationRequest, Security)> {
        let MobileIdentity::Guti(Guti { guami, tmsi }) = readable.identity else {
            return None;
        };
        let key_set = readable.key_set.filter(|key_set| !key_set.is_mapped())?;
        if guami != self.config.guami {
            return None;
        }
        let security = self.phones.security_of(tmsi, key_set.id())?;
        let request = match security.context.open_initial(octets) {
            Ok(request) => request,
            Err(error) => {
                ctx.emit(|| Event::UnreadableNas { phone: id, error });
                return None;
            }
        };
        let (security, old) = self.phones.resume(id, tmsi)?;
        ctx.emit(|| Event::Recognized(id));
        if let Some(old) = old {
            self.release(old, CauseNas::NormalRelease, ctx);
        }
        Some((request, security))
    }

    /// Goes on with a phone that needs no authentication, because its request was
    /// protected with keys that the AMF knows.
    fn continue_with_keys(
        &mut self,
        id: AmfUeNgapId,
        request: RegistrationRequest,
        mut security: Security,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let capability = match self.check_request(&request) {
            Ok(capability) => capability,
            Err(cause) => return self.reject(id, cause, Some(&mut security.context), ctx),
        };
        let request = Request {
            capability,
            old_key_set: Some(security.key_set),
            slices: request.requested_slices.unwrap_or_default(),
            resend: false,
        };
        let k_gnb = security.k_gnb();
        self.register_in_udm(id, request, Keys { security, k_gnb }, ctx);
    }

    /// Refuses what the AMF cannot serve. Returns the algorithms that the phone supports.
    fn check_request(
        &self,
        request: &RegistrationRequest,
    ) -> Result<UeSecurityCapability, GmmCause> {
        registration_asked_for(request)?;
        // Without a capability it is the case of §5.5.1.2.8 i), which leaves the cause
        // to us.
        (request.security_capability.as_ref())
            .filter(|capability| {
                capability.supports_encryption(self.config.ciphering.into())
                    && capability.supports_integrity(Algorithm::Aes)
            })
            .cloned()
            .ok_or(GmmCause::UeSecurityCapabilitiesMismatch)
    }

    /// Lets a phone go whose first message cannot be read (§5.5.1.2.8 b, §7).
    fn first_message_unreadable(
        &mut self,
        id: AmfUeNgapId,
        octets: &[u8],
        error: DecodeError,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let error_event = OpenError::Decode(error);
        ctx.emit(|| Event::UnreadableNas {
            phone: id,
            error: error_event,
        });
        let is_registration = nas_transport::is_registration_request(octets);
        match error.cause() {
            Some(cause) if is_registration => self.reject(id, cause, None, ctx),
            _ => {
                if let Some(answer) = error.answer() {
                    self.send_plain(id, answer, ctx);
                }
                self.release(id, CauseNas::Unspecified, ctx);
            }
        }
    }

    /// Handles every later message of a phone.
    pub(crate) fn receive_nas(&mut self, id: AmfUeNgapId, octets: &[u8], ctx: &mut Ctx<'_, Self>) {
        let Some(step) = self.phones.take_step(id) else {
            return;
        };
        match step {
            Step::Identity(request) => self.receive_identity(id, octets, request, ctx),
            Step::Answer {
                request,
                authentication,
            } => self.receive_answer(id, octets, request, authentication, ctx),
            Step::SecurityMode { request, security } => {
                self.receive_security_mode(id, octets, request, security, ctx);
            }
            Step::Accepted {
                registration,
                security,
            } => self.receive_complete(id, octets, registration, security, ctx),
            Step::Registered {
                registration,
                mut security,
            } => {
                // Nothing that a registered phone can say is implemented.
                if self.open(id, octets, &mut security.context, ctx).is_some() {
                    ctx.emit(|| Event::UnexpectedNas(id));
                }
                let step = Step::Registered {
                    registration,
                    security,
                };
                self.phones.set_step(id, step);
            }
            // The AMF does not wait for the phone.
            Step::Challenge(_)
            | Step::Confirmation(_)
            | Step::UdmRegistration { .. }
            | Step::AccessData { .. }
            | Step::Release => {
                self.phones.set_step(id, step);
                ctx.emit(|| Event::UnexpectedNas(id));
            }
        }
    }

    pub(crate) fn receive_nausf(&mut self, message: nausf::Message, ctx: &mut Ctx<'_, Self>) {
        match message {
            nausf::Message::AuthenticateResponse(response) => {
                let Some((id, step)) = self.answered(response.id, ctx) else {
                    return;
                };
                match (step, response.result) {
                    (Step::Challenge(request), Ok(authentication)) => {
                        self.challenge(id, request, authentication, ctx);
                    }
                    (Step::Challenge(_), Err(error)) => {
                        self.reject(id, refusal_by_ausf(error), None, ctx);
                    }
                    (step, _) => self.wrong_answer(id, step, ctx),
                }
            }
            nausf::Message::ConfirmResponse(response) => {
                let Some((id, step)) = self.answered(response.id, ctx) else {
                    return;
                };
                match (step, response.result) {
                    (
                        Step::Confirmation(request),
                        Ok(Confirmation::Success {
                            k_seaf,
                            supi: Some(supi),
                        }),
                    ) => self.secure(id, request, &k_seaf, supi, ctx),
                    // Without a SUPI there is no key, although the AMF sent a SUCI.
                    (Step::Confirmation(_), Ok(Confirmation::Success { supi: None, .. })) => {
                        self.reject(id, GmmCause::ProtocolErrorUnspecified, None, ctx);
                    }
                    (Step::Confirmation(_), Ok(Confirmation::Failure)) => {
                        self.reject_authentication(id, ctx);
                    }
                    (Step::Confirmation(_), Err(error)) => {
                        self.reject(id, refusal_by_ausf(error), None, ctx);
                    }
                    (step, _) => self.wrong_answer(id, step, ctx),
                }
            }
            nausf::Message::Authenticate(_) | nausf::Message::Confirm(_) => {
                ctx.emit(|| Event::Ignored);
            }
        }
    }

    pub(crate) fn receive_nudm(&mut self, message: nudm::Message, ctx: &mut Ctx<'_, Self>) {
        match message {
            nudm::Message::RegisterAmfResponse(response) => {
                let Some((id, step)) = self.answered(response.id, ctx) else {
                    return;
                };
                match (step, response.result) {
                    (Step::UdmRegistration { request, keys }, Ok(())) => {
                        self.ask_access_data(id, request, keys, ctx);
                    }
                    (Step::UdmRegistration { mut keys, .. }, Err(error)) => {
                        self.reject(
                            id,
                            refusal_by_udm(error),
                            Some(&mut keys.security.context),
                            ctx,
                        );
                    }
                    (step, _) => self.wrong_answer(id, step, ctx),
                }
            }
            nudm::Message::GetAccessDataResponse(response) => {
                let Some((id, step)) = self.answered(response.id, ctx) else {
                    return;
                };
                match (step, response.result) {
                    (Step::AccessData { request, keys }, Ok(data)) => {
                        self.accept(id, &request, keys, &data, ctx);
                    }
                    (Step::AccessData { mut keys, .. }, Err(error)) => {
                        self.reject(
                            id,
                            refusal_by_udm(error),
                            Some(&mut keys.security.context),
                            ctx,
                        );
                    }
                    (step, _) => self.wrong_answer(id, step, ctx),
                }
            }
            nudm::Message::GenerateAuthData(_)
            | nudm::Message::GenerateAuthDataResponse(_)
            | nudm::Message::ConfirmAuth(_)
            | nudm::Message::ConfirmAuthResponse(_)
            | nudm::Message::RegisterAmf(_)
            | nudm::Message::GetAccessData(_) => ctx.emit(|| Event::Ignored),
        }
    }

    /// Finds the phone that waits for an answer of another function, and takes its
    /// step out.
    fn answered(
        &mut self,
        question: sbi::RequestId,
        ctx: &mut Ctx<'_, Self>,
    ) -> Option<(AmfUeNgapId, Step)> {
        let found = self.phones.answered(question);
        let found = found.and_then(|id| Some((id, self.phones.take_step(id)?)));
        if found.is_none() {
            ctx.emit(|| Event::Ignored);
        }
        found
    }

    /// Drops an answer that is of no use: of a kind that was not asked for, or about a
    /// phone that is being released, such as the one to a failure that was reported.
    fn wrong_answer(&mut self, id: AmfUeNgapId, step: Step, ctx: &mut Ctx<'_, Self>) {
        if !matches!(step, Step::Release) {
            ctx.emit(|| Event::Ignored);
        }
        self.phones.set_step(id, step);
    }

    /// Tells the UDM that this AMF serves the phone (TS 23.502 §4.2.2.2.2, step 14a).
    pub(crate) fn register_in_udm(
        &mut self,
        id: AmfUeNgapId,
        request: Request,
        keys: Keys,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(supi) = self.phones.supi(id) else {
            return;
        };
        self.phones
            .set_step(id, Step::UdmRegistration { request, keys });
        let operation = RegisterAmf {
            supi,
            guami: self.config.guami,
        };
        let question = sbi::Request {
            id: self.phones.ask(id),
            operation,
        };
        self.ask_udm(nudm::Message::RegisterAmf(question), ctx);
    }

    /// Asks the UDM what the phone may do (step 14b).
    fn ask_access_data(
        &mut self,
        id: AmfUeNgapId,
        request: Request,
        keys: Keys,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(supi) = self.phones.supi(id) else {
            return;
        };
        self.phones.set_step(id, Step::AccessData { request, keys });
        let question = sbi::Request {
            id: self.phones.ask(id),
            operation: GetAccessData { supi },
        };
        self.ask_udm(nudm::Message::GetAccessData(question), ctx);
    }

    /// Accepts the phone, and gives the gNB what it needs to serve it (step 21,
    /// TS 24.501 §5.5.1.2.4, TS 38.413 §8.3.1.2).
    fn accept(
        &mut self,
        id: AmfUeNgapId,
        request: &Request,
        keys: Keys,
        data: &AccessData,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Keys {
            mut security,
            k_gnb,
        } = keys;
        let Some(connection) = self.phones.connection(id) else {
            return;
        };
        let area = connection.tracking_area;
        let mut available = (self.gnbs.get(&connection.gnb))
            .filter(|_| area.plmn == self.config.guami.plmn)
            .and_then(|gnb| gnb.tracking_areas.get(&area.tac))
            .cloned()
            .unwrap_or_default();
        available.retain(|slice| self.config.slices.contains(slice));
        let allowed_slices = slices::allowed(&request.slices, &data.slices, &available);
        if allowed_slices.is_empty() {
            // Cause 62 is only for a phone that asked for slices (§A.1). For another,
            // we choose the cause that makes it look for a better area.
            let cause = if request.slices.is_empty() {
                GmmCause::NoSuitableCells
            } else {
                GmmCause::NoNetworkSlicesAvailable
            };
            return self.reject(id, cause, Some(&mut security.context), ctx);
        }

        // Nobody must be able to guess the number (TS 33.501 §6.12.3).
        let numbers = || {
            let mut octets = [0; 4];
            ctx.fill_random(&mut octets);
            u32::from_be_bytes(octets)
        };
        let Some(tmsi) = self.phones.assign_tmsi(id, numbers) else {
            return;
        };
        let guami = self.config.guami;
        let guti = Guti { guami, tmsi };
        let accept = RegistrationAccept {
            access: AccessType::ThreeGpp,
            guti: Some(guti),
            tracking_areas: Some(vec![area]),
            allowed_slices: Some(allowed_slices.clone()),
            // The AMF does not watch whether phones are still there, so they need not
            // say so.
            periodic_update_timer: Some(nas::Timer::Deactivated),
        };
        let nas = protect(id, accept, &mut security.context, ctx);
        let setup = InitialContextSetupRequest {
            amf_ue_id: id,
            ran_ue_id: connection.ran_id,
            guami,
            allowed_slices: allowed_slices.clone(),
            security_capabilities: (&request.capability).into(),
            key: ngap::KGnb::from_bytes(*k_gnb.as_bytes()),
            nas,
        };
        send_ngap(connection.gnb, &setup.into(), ctx);
        let registration = Registration {
            guti,
            allowed_slices,
        };
        let step = Step::Accepted {
            registration,
            security,
        };
        self.phones.set_step(id, step);
    }

    /// Takes the answer to a Registration Accept (step 22).
    fn receive_complete(
        &mut self,
        id: AmfUeNgapId,
        octets: &[u8],
        registration: Registration,
        mut security: Security,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let message = self.open(id, octets, &mut security.context, ctx);
        if let Some(nas::Message::RegistrationComplete(_)) = message {
            let guti = registration.guti;
            let step = Step::Registered {
                registration,
                security,
            };
            self.phones.set_step(id, step);
            ctx.emit(|| Event::Registered { phone: id, guti });
        } else {
            let step = Step::Accepted {
                registration,
                security,
            };
            self.keep_waiting(id, message.as_ref(), step, ctx);
        }
    }

    /// Goes on waiting after something other than the awaited message arrived.
    /// `message` is `None` if it could not be read, which was reported already.
    pub(crate) fn keep_waiting(
        &mut self,
        id: AmfUeNgapId,
        message: Option<&nas::Message>,
        step: Step,
        ctx: &mut Ctx<'_, Self>,
    ) {
        self.phones.set_step(id, step);
        if message.is_some() {
            ctx.emit(|| Event::UnexpectedNas(id));
        }
    }

    pub(crate) fn ask_ausf(&self, message: nausf::Message, ctx: &mut Ctx<'_, Self>) {
        ctx.send(self.config.ausf, Message::Nausf(message));
    }

    fn ask_udm(&self, message: nudm::Message, ctx: &mut Ctx<'_, Self>) {
        ctx.send(self.config.udm, Message::Nudm(message));
    }
}

/// Refuses what is not an initial registration.
pub(crate) fn registration_asked_for(request: &RegistrationRequest) -> Result<(), GmmCause> {
    match request.kind {
        RegistrationKind::Initial => Ok(()),
        // Not implemented. With this cause, the phone registers from the start
        // (§5.5.1.3.5).
        RegistrationKind::MobilityUpdate | RegistrationKind::PeriodicUpdate => {
            Err(GmmCause::UeIdentityCannotBeDerived)
        }
        // Not implemented either.
        _ => Err(GmmCause::ProtocolErrorUnspecified),
    }
}
