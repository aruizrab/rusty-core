//! Initial registration of a phone (TS 24.501 §5.5.1.2, TS 23.502 §4.2.2.2.2).
//!
//! Each answer that arrives takes the [`Step`] of its phone, which holds what is
//! needed to go on, and puts the next one in its place.

use alloc::{vec, vec::Vec};

use rusty_core_codec::{
    nas::{
        self, AccessType, Algorithm, DecodeError, GmmCause, GmmStatus, IdentityRequest,
        IdentityType, InitialMessage, KeySet, MobileIdentity, OpenError, RegistrationAccept,
        RegistrationKind, RegistrationRequest, UeSecurityCapability,
    },
    ngap::{self, AmfUeNgapId, Cause, CauseNas, InitialContextSetupRequest, RrcEstablishmentCause},
    sbi::{
        self, SubscribedSlices, SupiOrSuci,
        nausf::{self, Authentication, Confirmation, EapStep, Method},
        nudm::{self, GetAccessData, RegisterAmf},
    },
};
use rusty_core_crypto::key::KGnb;
use rusty_core_node::{Ctx, NodeId};
use rusty_core_types::{Gather as _, Guti, Snssai, Supi, Tmsi, collections::BTreeSet};

use crate::{
    Amf, Event, Failure, Timer,
    admission::Admission,
    configuration::Entitlement,
    congestion::Wish,
    deregistration::leaves_this_access,
    n2::send_ngap,
    nas_transport::{FirstRequest, first_request, read_unverified, uses_new_keys},
    phones::{Asked, Question, Registration, Repaired, Request, Step},
    reachability::for_phones,
    refusal::{no_slices, refusal_by_ausf, refusal_by_udm},
    slices,
};

impl Amf {
    /// Handles the first message of a phone.
    pub(crate) fn receive_first(
        &mut self,
        id: AmfUeNgapId,
        octets: &[u8],
        cause: Option<RrcEstablishmentCause>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        match read_unverified(octets) {
            Ok((nas::Message::RegistrationRequest(request), was_protected)) => {
                let kind = request.kind;
                ctx.emit(|| Event::RegistrationRequested {
                    phone: id,
                    kind,
                    is_repeated: false,
                });
                let urgency = Wish::Registration(kind).urgency(cause);
                self.phones.comes_for(id, urgency);
                self.begin(id, octets, (&request, was_protected), true, ctx);
            }
            Ok((nas::Message::DeregistrationRequest(request), _)) => {
                self.leave_from_idle(id, octets, &request, ctx);
            }
            Ok((nas::Message::ServiceRequest(request), _)) => {
                let urgency = Wish::Service(request.kind).urgency(cause);
                self.phones.comes_for(id, urgency);
                self.begin_service(id, octets, &request, ctx);
            }
            Ok(_) => {
                ctx.emit(|| Event::UnexpectedNas(id));
                let cause = GmmCause::MessageTypeNotCompatible;
                self.send(id, GmmStatus { cause }, ctx);
                self.release(id, Cause::Nas(CauseNas::Unspecified), ctx);
            }
            Err(error) => self.first_message_unreadable(id, octets, error, ctx),
        }
    }

    /// Begins with a request on a connection that is not protected yet. If it `is_first` there, the AMF can turn the
    /// phone away.
    fn begin(
        &mut self,
        id: AmfUeNgapId,
        octets: &[u8],
        (request, was_protected): (&RegistrationRequest, bool),
        is_first: bool,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let tmsi = self.tmsi_in(&request.identity);
        let recognized = self.recognize(id, octets, tmsi, request.key_set, ctx);
        if is_first && self.turns_away(id, Wish::Registration(request.kind), ctx) {
            return;
        }
        if let Some((InitialMessage::Registration(request), key_set)) = recognized {
            return self.continue_with_keys(id, &request, key_set, ctx);
        }
        // A phone only protects its request if it has keys. The AMF does not have them,
        // or the check failed, so it needs the request again (§4.4.4.3).
        let resend = was_protected || request.container.is_some();
        let old_key_set = request.key_set.map(KeySet::id);
        let kept = match self.accept_request(request, old_key_set, resend) {
            Ok(kept) => kept,
            Err(cause) => return self.reject(id, cause, ctx),
        };
        if let MobileIdentity::Suci(suci) = &request.identity {
            self.authenticate(id, SupiOrSuci::Suci(suci.clone()).into(), kept, None, ctx);
        } else {
            let identity = IdentityType::Suci;
            self.send(id, IdentityRequest { identity }, ctx);
            self.enter(id, Step::Identity(kept), ctx);
        }
    }

    /// The temporary number in an identity that this AMF gave to a phone.
    pub(crate) fn tmsi_in(&self, identity: &MobileIdentity) -> Option<Tmsi> {
        let MobileIdentity::Guti(Guti { guami, tmsi }) = *identity else {
            return None;
        };
        (guami == self.config.guami).then_some(tmsi)
    }

    /// Whether a first message is from a phone that the AMF knows, so that [`Self::recognize`]
    /// would find it.
    pub(crate) fn is_known(&mut self, octets: &[u8]) -> bool {
        let (tmsi, key_set) = match read_unverified(octets) {
            Ok((nas::Message::RegistrationRequest(request), _)) => {
                (self.tmsi_in(&request.identity), request.key_set)
            }
            Ok((nas::Message::DeregistrationRequest(request), _))
                if leaves_this_access(&request) =>
            {
                (self.tmsi_in(&request.identity), request.key_set)
            }
            Ok((nas::Message::ServiceRequest(request), _)) => {
                (self.tmsi_of_service(&request), request.key_set)
            }
            _ => return false,
        };
        let security = self.phones.security_of(tmsi, key_set);
        // Nothing changes yet, because the message is read again.
        security.is_some_and(|it| it.context.clone().open_initial(octets).is_ok())
    }

    /// Finds the phone that has the temporary number in a first message, and checks with
    /// its keys that the message is its own (§4.4.2.5, §4.4.6). Returns the whole message and
    /// the number of the keys, which protect the connection from then on.
    ///
    /// If the check fails, the phone has to be authenticated. What is known about it stays,
    /// because the message may come from someone else (§4.4.4.3).
    pub(crate) fn recognize(
        &mut self,
        id: AmfUeNgapId,
        octets: &[u8],
        tmsi: Option<Tmsi>,
        key_set: Option<KeySet>,
        ctx: &mut Ctx<'_, Self>,
    ) -> Option<(InitialMessage, u8)> {
        let security = self.phones.security_of(tmsi, key_set)?;
        let key_set = security.key_set;
        let message = match security.context.open_initial(octets) {
            Ok(message) => message,
            Err(error) => {
                ctx.emit(|| Event::UnreadableNas { phone: id, error });
                return None;
            }
        };
        let old = self.phones.connected_with(tmsi?);
        // Before the phone has the new connection, so that nothing of the old one gets there.
        let messages = old.map(|old| self.leave_connection(old, ctx));
        self.phones.resume(id, tmsi?);
        self.is_back(id, ctx);
        ctx.emit(|| Event::Recognized(id));
        for message in messages.into_iter().flatten() {
            self.hold(id, message, ctx);
        }
        Some((message, key_set))
    }

    /// Goes on with a phone whose request was protected with keys that the AMF knows. It
    /// needs no authentication, unless these keys are nearly used up (§4.4.3.5).
    fn continue_with_keys(
        &mut self,
        id: AmfUeNgapId,
        request: &RegistrationRequest,
        key_set: u8,
        ctx: &mut Ctx<'_, Self>,
    ) {
        if matches!(
            request.kind,
            RegistrationKind::MobilityUpdate | RegistrationKind::PeriodicUpdate
        ) {
            return self.update_registration(id, request, key_set, ctx);
        }
        let request = match self.accept_request(request, Some(key_set), false) {
            Ok(request) => request,
            Err(cause) => return self.reject(id, cause, ctx),
        };
        let Some(supi) = self.phones.supi(id) else {
            return;
        };
        self.report_still_registered(id, supi, true, ctx);
        let Some(security) = self.phones.security(id) else {
            return;
        };
        if security.context.needs_new_keys() {
            return self.authenticate(id, SupiOrSuci::Supi(supi).into(), request, None, ctx);
        }
        let k_gnb = security.k_gnb();
        self.check_device(id, request, k_gnb, ctx);
    }

    /// A phone proved who it is, for an initial registration if `is_initial` (§5.5.1.2.8 f).
    pub(crate) fn report_still_registered(
        &self,
        id: AmfUeNgapId,
        supi: Supi,
        is_initial: bool,
        ctx: &mut Ctx<'_, Self>,
    ) {
        if is_initial && self.phones.is_registered(supi) {
            ctx.emit(|| Event::StillRegistered(id));
        }
    }

    /// Handles a request that arrives when the connection had one already
    /// (§5.5.1.2.8 d to f, §5.4.2.7 c, §5.4.3.6 c and d).
    fn begin_again(
        &mut self,
        id: AmfUeNgapId,
        octets: &[u8],
        step: Step,
        request: &RegistrationRequest,
        was_protected: bool,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let is_accepted = matches!(step, Step::Accepted { .. });
        // Whoever waits for new keys was registered before, and so was whoever updates that.
        let is_finished = step.registration().is_some() && !is_accepted;
        let last = step.request().map(|last| &last.whole);
        let is_repeated = !is_finished && last == Some(&octets_of(request));
        ctx.emit(|| Event::RegistrationRequested {
            phone: id,
            kind: request.kind,
            is_repeated,
        });
        if is_repeated {
            self.phones.set_step(id, step);
            ctx.emit(|| Event::UnexpectedNas(id));
            if is_accepted {
                // The phone did not get the answer. This does not count as an expiry (d).
                self.wait_again(id, Timer::Accept(id), ctx);
                self.ask_again(id, ctx);
            }
            return;
        }
        let supi = self.phones.supi(id);
        // It counts as registered until it is accepted or rejected.
        self.phones.remember(id, &step);
        self.phones.start_over(id);
        self.clean_up_if_unknown(supi, ctx);
        match self.phones.security(id).map(|security| security.key_set) {
            // The request was protected with them.
            Some(key_set) => self.continue_with_keys(id, request, key_set, ctx),
            None => self.begin(id, octets, (request, was_protected), false, ctx),
        }
    }

    /// Checks whether the AMF can serve a request, and keeps what is needed later.
    fn accept_request(
        &self,
        request: &RegistrationRequest,
        old_key_set: Option<u8>,
        resend: bool,
    ) -> Result<Request, GmmCause> {
        Ok(Request {
            capability: self.check_request(request)?,
            old_key_set,
            slices: request.requested_slices.clone().unwrap_or_default(),
            refused_slices: Vec::new(),
            reads_extended_refusals: request.reads_extended_refusals,
            resend,
            whole: octets_of(request),
            says_sessions: false,
            repaired: Repaired::default(),
            registered: None,
        })
    }

    /// Refuses what the AMF cannot serve. Returns the algorithms that the phone supports.
    fn check_request(
        &self,
        request: &RegistrationRequest,
    ) -> Result<UeSecurityCapability, GmmCause> {
        registration_asked_for(request)?;
        self.check_capability(request)
    }

    pub(crate) fn check_capability(
        &self,
        request: &RegistrationRequest,
    ) -> Result<UeSecurityCapability, GmmCause> {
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
        match error.cause().zip(first_request(octets)) {
            Some((cause, FirstRequest::Registration)) => self.reject(id, cause, ctx),
            // §5.6.1.8 b.
            Some((cause, FirstRequest::Service)) => self.refuse_service(id, cause, None, ctx),
            None => {
                if let Some(answer) = error.answer() {
                    self.send(id, answer, ctx);
                }
                self.release(id, Cause::Nas(CauseNas::Unspecified), ctx);
            }
        }
    }

    /// Handles every later message of a phone.
    pub(crate) fn receive_nas(&mut self, id: AmfUeNgapId, octets: &[u8], ctx: &mut Ctx<'_, Self>) {
        match self.phones.take_step(id) {
            None => {}
            Some(Step::Release) => {
                self.phones.set_step(id, Step::Release);
                ctx.emit(|| Event::UnexpectedNas(id));
            }
            Some(Step::SecurityMode { request, new, eap }) if uses_new_keys(octets) => {
                self.receive_security_mode(id, octets, request, new, eap, ctx);
            }
            Some(step) => {
                let received = self.read(id, octets, ctx);
                let is_heard = received.is_some();
                match received {
                    Some((nas::Message::RegistrationRequest(request), was_protected)) => {
                        self.begin_again(id, octets, step, &request, was_protected, ctx);
                    }
                    Some((nas::Message::DeregistrationRequest(request), _)) => {
                        self.receive_deregistration(id, step, &request, ctx);
                    }
                    Some((nas::Message::ServiceRequest(request), _)) => {
                        self.serve_again(id, step, &request, ctx);
                    }
                    Some((message, _)) => self.receive_expected(id, step, message, ctx),
                    None => self.phones.set_step(id, step),
                }
                if is_heard {
                    self.remind_of_slices(id, ctx);
                }
            }
        }
        self.renew_keys_if_needed(id, ctx);
    }

    /// Handles a message if the AMF waits for it, and drops it otherwise.
    fn receive_expected(
        &mut self,
        id: AmfUeNgapId,
        step: Step,
        message: nas::Message,
        ctx: &mut Ctx<'_, Self>,
    ) {
        match (step, message) {
            (Step::Identity(request), nas::Message::IdentityResponse(response)) => {
                self.receive_identity(id, response, request, ctx);
            }
            (Step::DeviceIdentity { request, k_gnb }, nas::Message::IdentityResponse(response)) => {
                self.receive_device(id, &response, request, k_gnb, ctx);
            }
            (
                Step::Answer {
                    request,
                    subject,
                    authentication,
                },
                nas::Message::AuthenticationResponse(response),
            ) => self.receive_answer(id, response, subject, request, authentication, ctx),
            (
                Step::Answer {
                    request,
                    subject,
                    authentication,
                },
                nas::Message::AuthenticationFailure(failure),
            ) => self.receive_refusal(id, &failure, subject, request, authentication, ctx),
            // A phone that refuses the command does not use its keys either
            // (§4.4.4.3, §5.4.2.5).
            (step @ Step::SecurityMode { .. }, nas::Message::SecurityModeReject(reject)) => {
                self.phones.set_step(id, step);
                self.abort(id, Failure::SecurityModeRefused(reject.cause), ctx);
                self.release(id, Cause::Nas(CauseNas::Unspecified), ctx);
            }
            (step @ Step::SecurityMode { .. }, nas::Message::SecurityModeComplete(_)) => {
                self.phones.set_step(id, step);
                let error = OpenError::NotProtected;
                ctx.emit(|| Event::UnreadableNas { phone: id, error });
            }
            (
                Step::Accepted {
                    mut request,
                    registration,
                },
                nas::Message::RegistrationComplete(_),
            ) => {
                self.phones.confirm_tmsi(id);
                self.slices_confirmed(id);
                request.registered = None;
                let guti = registration.guti;
                let step = Step::Registered {
                    request,
                    registration,
                };
                self.enter(id, step, ctx);
                ctx.emit(|| Event::Registered { phone: id, guti });
                self.end_lost_sessions(id, ctx);
                self.bring_what_waits(id, ctx);
            }
            (step, nas::Message::ConfigurationUpdateComplete(_)) => {
                self.phones.set_step(id, step);
                self.configuration_confirmed(id, ctx);
            }
            (Step::Removal(_), nas::Message::NetworkDeregistrationAccept(_)) => {
                self.removal_accepted(id, ctx);
            }
            (step, nas::Message::UlNasTransport(transport)) if step.registration().is_some() => {
                let registration = step.registration().cloned();
                self.phones.set_step(id, step);
                if let Some(registration) = registration {
                    self.receive_transport(id, &registration, transport, ctx);
                }
            }
            (step, _) => {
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
                    (Step::Challenge { request, subject }, Ok(authentication)) => {
                        self.challenge(id, subject, request, authentication, ctx);
                    }
                    (step @ Step::Challenge { .. }, Err(error)) => {
                        self.refuse(id, &step, refusal_by_ausf(error), ctx);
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
                        Step::Confirmation { request, .. },
                        Ok(Confirmation::Success { k_seaf, supi }),
                    ) => self.authenticated(id, request, &k_seaf, supi, None, ctx),
                    (Step::Confirmation { .. }, Ok(Confirmation::Failure)) => {
                        self.reject_authentication(id, None, ctx);
                    }
                    (step @ Step::Confirmation { .. }, Err(error)) => {
                        self.not_confirmed(id, step, error, ctx);
                    }
                    (step, _) => self.wrong_answer(id, step, ctx),
                }
            }
            nausf::Message::ContinueEapResponse(response) => {
                let Some((id, step)) = self.answered(response.id, ctx) else {
                    return;
                };
                match (step, response.result) {
                    (
                        Step::Confirmation {
                            request,
                            subject,
                            context,
                        },
                        Ok(EapStep::Request(packet)),
                    ) => {
                        let method = Method::Eap(packet);
                        let authentication = Authentication { context, method };
                        self.challenge(id, subject, request, authentication, ctx);
                    }
                    (
                        Step::Confirmation { request, .. },
                        Ok(EapStep::Success {
                            packet,
                            k_seaf,
                            supi,
                        }),
                    ) => self.authenticated(id, request, &k_seaf, supi, Some(packet), ctx),
                    (Step::Confirmation { .. }, Ok(EapStep::Failure(packet))) => {
                        self.reject_authentication(id, packet, ctx);
                    }
                    (step @ Step::Confirmation { .. }, Err(error)) => {
                        self.not_confirmed(id, step, error, ctx);
                    }
                    (step, _) => self.wrong_answer(id, step, ctx),
                }
            }
            nausf::Message::Authenticate(_)
            | nausf::Message::Confirm(_)
            | nausf::Message::ContinueEap(_) => {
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
                    (Step::UdmRegistration { request, k_gnb }, Ok(())) => {
                        self.ask_access_data(id, request, k_gnb, ctx);
                    }
                    (Step::UdmRegistration { .. }, Err(error)) => {
                        // The UDM remembers nothing about a phone that it does not have.
                        if error == nudm::Error::UserNotFound
                            && let Some(supi) = self.phones.supi(id)
                        {
                            self.known_to_udm.remove(&supi);
                        }
                        self.reject(id, refusal_by_udm(error), ctx);
                    }
                    (step, _) => self.wrong_answer(id, step, ctx),
                }
            }
            nudm::Message::GetAccessDataResponse(response) => {
                let Some((id, step)) = self.answered(response.id, ctx) else {
                    return;
                };
                match (step, response.result) {
                    (Step::AccessData { request, k_gnb }, Ok(data)) => {
                        self.keep_subscribed_limits(id, data.ue_ambr, data.slice_rates);
                        let slices = data.slices;
                        if let Some(nssf) = self.config.nssf {
                            return self.ask_slices(nssf, id, (request, slices), k_gnb, ctx);
                        }
                        let available = self.slices_at(id);
                        self.accept_with(id, request, &k_gnb, &slices, &available, ctx);
                    }
                    (Step::AccessData { .. }, Err(error)) => {
                        self.reject(id, refusal_by_udm(error), ctx);
                    }
                    (step, _) => self.wrong_answer(id, step, ctx),
                }
            }
            // The AMF is done with the phone already.
            nudm::Message::DeregisterAmfResponse(_) => {}
            nudm::Message::GenerateAuthData(_)
            | nudm::Message::GenerateAuthDataResponse(_)
            | nudm::Message::ConfirmAuth(_)
            | nudm::Message::ConfirmAuthResponse(_)
            | nudm::Message::RegisterAmf(_)
            | nudm::Message::DeregisterAmf(_)
            | nudm::Message::RegisterSmf(_)
            | nudm::Message::RegisterSmfResponse(_)
            | nudm::Message::DeregisterSmf(_)
            | nudm::Message::DeregisterSmfResponse(_)
            | nudm::Message::GetAccessData(_)
            | nudm::Message::GetSessionData(_)
            | nudm::Message::GetSessionDataResponse(_) => ctx.emit(|| Event::Ignored),
        }
    }

    /// Finds the phone that waits for an answer of another function, and takes its
    /// step out.
    pub(crate) fn answered(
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
    pub(crate) fn wrong_answer(&mut self, id: AmfUeNgapId, step: Step, ctx: &mut Ctx<'_, Self>) {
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
        k_gnb: KGnb,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(supi) = self.phones.supi(id) else {
            return;
        };
        self.enter(id, Step::UdmRegistration { request, k_gnb }, ctx);
        // The phone has no session any more. The clause says so for an AMF from which the
        // phone went to another one (step 14d).
        self.give_up_sessions(id, supi, ctx);
        self.known_to_udm.insert(supi);
        let operation = RegisterAmf {
            supi,
            guami: self.config.guami,
            recovery_time: self.recovery_time,
        };
        let question = |id| Asked::Nudm(nudm::Message::RegisterAmf(sbi::Request { id, operation }));
        self.ask(id, self.config.udm, question, ctx);
    }

    /// Asks the UDM what the phone may do (step 14b).
    fn ask_access_data(
        &mut self,
        id: AmfUeNgapId,
        request: Request,
        k_gnb: KGnb,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(supi) = self.phones.supi(id) else {
            return;
        };
        self.enter(id, Step::AccessData { request, k_gnb }, ctx);
        let operation = GetAccessData { supi };
        let question =
            |id| Asked::Nudm(nudm::Message::GetAccessData(sbi::Request { id, operation }));
        self.ask(id, self.config.udm, question, ctx);
    }

    /// The slices that both the AMF and the gNB support where the phone is, and that may be
    /// used there at the moment.
    pub(crate) fn slices_at(&self, id: AmfUeNgapId) -> BTreeSet<Snssai> {
        let mut available = self.supported_at(id);
        if let Some(connection) = self.phones.connection(id) {
            let area = connection.tracking_area.tac;
            available.retain(|slice| self.availability.allows(*slice, area));
        }
        available
    }

    /// Whether the NSSF took a slice away where the phone is.
    pub(crate) fn is_slice_away(&self, id: AmfUeNgapId, slice: Snssai) -> bool {
        let connection = self.phones.connection(id);
        connection.is_some_and(|it| !self.availability.allows(slice, it.tracking_area.tac))
    }

    /// The slices that both the AMF and the gNB support where the phone is.
    pub(crate) fn supported_at(&self, id: AmfUeNgapId) -> BTreeSet<Snssai> {
        let Some(connection) = self.phones.connection(id) else {
            return BTreeSet::new();
        };
        let area = connection.tracking_area;
        let mut supported = (self.gnbs.get(&connection.gnb))
            .filter(|_| area.plmn == self.config.guami.plmn)
            .and_then(|gnb| gnb.tracking_areas.get(&area.tac))
            .cloned()
            .unwrap_or_default();
        supported.retain(|slice| self.config.slices.contains(slice));
        supported
    }

    /// Accepts the phone if it may use one of the slices that are `available` where it is.
    pub(crate) fn accept_with(
        &mut self,
        id: AmfUeNgapId,
        mut request: Request,
        k_gnb: &KGnb,
        subscribed: &SubscribedSlices,
        available: &BTreeSet<Snssai>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let allowed = slices::choose(
            subscribed,
            &request.slices,
            available,
            self.config.nsacf.as_ref(),
        );
        let in_network = slices::in_network(subscribed, &self.config.slices);
        request.refused_slices = slices::refused(&request.slices, &in_network, available);
        let admission = Admission::new(request, allowed, subscribed.clone());
        self.admit(id, admission, k_gnb, ctx);
    }

    /// Accepts the phone with these slices, unless there are none.
    pub(crate) fn accept_allowed(
        &mut self,
        id: AmfUeNgapId,
        request: Request,
        allowed: Vec<Snssai>,
        subscribed: &SubscribedSlices,
        k_gnb: &KGnb,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(default_slice) = slices::for_sessions(&allowed, subscribed) else {
            let cause = no_slices(&request.slices);
            return self.reject_slices(id, cause, &request, ctx);
        };
        if (self.config.nssf.is_some() || self.config.nsacf.is_some())
            && let Some(connection) = self.phones.connection(id)
        {
            // A phone that was registered still may not ask for what it was refused. It is told of that
            // later, once it is there.
            let had = self.phones.take_profile(id);
            let had = had.map_or_default(|had| had.registration.allowed_slices);
            let before = self.phones.entitlement(id).filter(|_| !had.is_empty());
            let mut entitlement = Entitlement {
                wanted: before.as_ref().map_or_default(|it| it.wanted.clone()),
                subscribed: subscribed.clone(),
                area: connection.tracking_area,
                is_in_doubt: before.is_some_and(|it| it.is_in_doubt),
            };
            entitlement.ask(&request.slices, &had, &self.config.slices);
            entitlement.is_in_doubt = false;
            self.phones.set_entitlement(id, entitlement);
        }
        self.accept(id, request, (allowed, default_slice), k_gnb, ctx);
    }

    /// Accepts the phone, and gives the gNB what it needs to serve it (step 21,
    /// TS 24.501 §5.5.1.2.4, TS 38.413 §8.3.1.2).
    pub(crate) fn accept(
        &mut self,
        id: AmfUeNgapId,
        request: Request,
        (allowed_slices, default_slice): (Vec<Snssai>, Snssai),
        k_gnb: &KGnb,
        ctx: &mut Ctx<'_, Self>,
    ) {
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
        let registration = Registration {
            guti,
            allowed_slices,
            default_slice,
        };
        if self.phones.set_up_context(id) {
            let accept = self.accept_message(id, &request, &registration);
            self.send_with_context(
                id,
                accept.map(Into::into),
                &request.capability,
                &registration,
                k_gnb,
                ctx,
            );
        } else {
            self.send_accept(id, &request, &registration, ctx);
            self.update_assistance(id, guti, ctx);
        }
        self.phones.begin_registration(id);
        ctx.emit(|| Event::RegistrationAccepted(id));
        self.ask_policy(id, &registration.allowed_slices, ctx);
        self.leave_other_slices(id, &registration.allowed_slices, ctx);
        let step = Step::Accepted {
            request,
            registration,
        };
        self.enter(id, step, ctx);
    }

    /// Gives the gNB what it needs to serve a phone, with a message for the phone if there is
    /// one already (TS 38.413 §8.3.1.2).
    pub(crate) fn send_with_context(
        &mut self,
        id: AmfUeNgapId,
        message: Option<nas::Message>,
        capability: &UeSecurityCapability,
        registration: &Registration,
        k_gnb: &KGnb,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let has_message = message.is_some();
        let nas = message.and_then(|message| self.protect(id, message, ctx));
        let Some(connection) = self
            .phones
            .connection(id)
            .filter(|_| nas.is_some() == has_message)
        else {
            return;
        };
        let setup = InitialContextSetupRequest {
            amf_ue_id: id,
            ran_ue_id: connection.ran_id,
            guami: self.config.guami,
            allowed_slices: registration.allowed_slices.clone(),
            security_capabilities: capability.into(),
            key: ngap::KGnb::from_bytes(*k_gnb.as_bytes()),
            nas,
            assistance: self.assistance(Some(registration.guti), connection.tracking_area),
            reports: self.wanted_reports(),
            slice_rates: self.slice_rates_of(id),
        };
        send_ngap(connection.gnb, &setup.into(), ctx);
        self.phones.use_key(id, k_gnb.clone());
    }

    /// Sends a Registration Accept to a phone that the gNB can already serve (TS 23.502
    /// §4.2.2.2.2, step 21).
    pub(crate) fn send_accept(
        &mut self,
        id: AmfUeNgapId,
        request: &Request,
        registration: &Registration,
        ctx: &mut Ctx<'_, Self>,
    ) {
        if let Some(accept) = self.accept_message(id, request, registration) {
            self.send_with_slices(id, accept, &registration.allowed_slices, ctx);
        }
    }

    /// `None` if the phone has no connection.
    fn accept_message(
        &self,
        id: AmfUeNgapId,
        request: &Request,
        registration: &Registration,
    ) -> Option<RegistrationAccept> {
        let area = self.phones.connection(id)?.tracking_area;
        let supi = self.phones.supi(id).filter(|_| request.says_sessions);
        Some(RegistrationAccept {
            access: AccessType::ThreeGpp,
            guti: Some(registration.guti),
            tracking_areas: Some(vec![area]),
            allowed_slices: Some(registration.allowed_slices.clone()),
            refused_slices: request.refused_slices.clone(),
            extended_refusals: request.is_refused_at_length(),
            sessions: supi.map(|supi| self.sessions.of(supi).into_iter().gather()),
            periodic_update_timer: Some(for_phones(self.config.periodic_update)),
        })
    }

    /// Asks another function something that the phone waits for. It is asked again if it does not
    /// answer.
    pub(crate) fn ask(
        &mut self,
        phone: AmfUeNgapId,
        to: NodeId,
        question: impl FnOnce(sbi::RequestId) -> Asked,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let id = self.phones.new_question();
        let asked = question(id);
        ctx.send(to, asked.clone().into());
        self.phones.ask(phone, Question { id, to, asked });
    }
}

/// Refuses what a phone cannot ask for that the AMF does not know.
pub(crate) fn registration_asked_for(request: &RegistrationRequest) -> Result<(), GmmCause> {
    match request.kind {
        RegistrationKind::Initial => Ok(()),
        // The AMF does not know the phone. With this cause, it registers from the start
        // (§5.5.1.3.5).
        RegistrationKind::MobilityUpdate | RegistrationKind::PeriodicUpdate => {
            Err(GmmCause::UeIdentityCannotBeDerived)
        }
        // Not implemented either.
        _ => Err(GmmCause::ProtocolErrorUnspecified),
    }
}

/// The request as it looks without protection, to compare it with another one.
pub(crate) fn octets_of(request: &RegistrationRequest) -> Vec<u8> {
    // What was decoded can be encoded.
    let message = nas::Message::from(request.clone());
    message.encode().unwrap_or_default()
}
