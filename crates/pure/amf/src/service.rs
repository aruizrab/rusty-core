//! Service request (TS 24.501 §5.6.1): a registered phone that lost its connection gets a new
//! one without registering again.

use alloc::vec::Vec;

use rusty_core_codec::{
    nas::{GmmCause, InitialMessage, ServiceAccept, ServiceReject, ServiceRequest},
    ngap::{AmfUeNgapId, Cause, CauseNas},
};
use rusty_core_node::Ctx;
use rusty_core_types::{Guti, PduSessionId, Supi, Tmsi, collections::BTreeSet};

use crate::{
    Amf, Event, congestion,
    phones::{Profile, Registration, Repaired, Request, Step},
    sessions::Wish,
};

impl Amf {
    /// Handles a service request that starts a connection. If it `may_wait`, the AMF can turn the phone away.
    ///
    /// If the AMF cannot tell with its keys who that is, or the phone is not registered, the
    /// phone has to register from the start (§5.6.1.5). What the AMF knows about the phone
    /// with this identity stays, because the request may come from someone else.
    pub(crate) fn begin_service(
        &mut self,
        id: AmfUeNgapId,
        octets: &[u8],
        request: &ServiceRequest,
        may_wait: bool,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let kind = request.kind;
        ctx.emit(|| Event::ServiceRequested { phone: id, kind });
        let guami = self.config.guami;
        let identity = request.identity;
        let tmsi = self.tmsi_of_service(request);
        let recognized = self.recognize(id, octets, tmsi, request.key_set, ctx);
        if may_wait && self.turns_away(id, congestion::Wish::Service(kind), ctx) {
            return;
        }
        let (Some((InitialMessage::Service(request), key_set)), Some(supi)) =
            (recognized, self.phones.supi(id))
        else {
            return self.refuse_service(id, GmmCause::UeIdentityCannotBeDerived, None, ctx);
        };
        let Some(Profile {
            capability,
            reads_extended_refusals,
            registration,
        }) = self.phones.take_profile(id)
        else {
            // The sessions ended with the registration.
            let sessions = request.sessions.map(|_| BTreeSet::new());
            return self.refuse_service(id, GmmCause::ImplicitlyDeregistered, sessions, ctx);
        };
        let Some(k_gnb) = self.phones.security(id).map(|security| security.k_gnb()) else {
            return;
        };
        let registration = Registration {
            guti: Guti {
                guami,
                tmsi: identity.tmsi(),
            },
            ..registration
        };
        self.phones.set_up_context(id);
        let accept = self.serve_sessions(id, supi, &request, ctx).map(Into::into);
        let is_accepted = accept.is_some();
        self.send_with_context(id, accept, &capability, &registration, &k_gnb, ctx);
        if is_accepted {
            ctx.emit(|| Event::ServiceAccepted(id));
        }
        let request = Request {
            capability,
            old_key_set: Some(key_set),
            slices: Vec::new(),
            refused_slices: Vec::new(),
            reads_extended_refusals,
            resend: false,
            whole: Vec::new(),
            says_sessions: false,
            repaired: Repaired::default(),
            registered: None,
        };
        let step = Step::Registered {
            request,
            registration,
        };
        self.enter(id, step, ctx);
        self.renew_keys_if_needed(id, ctx);
    }

    /// The temporary number in a request, if this AMF gave it to a phone.
    pub(crate) fn tmsi_of_service(&self, request: &ServiceRequest) -> Option<Tmsi> {
        let (identity, amf) = (request.identity, self.config.guami.amf);
        let is_ours = (identity.set(), identity.pointer()) == (amf.set(), amf.pointer());
        is_ours.then(|| identity.tmsi())
    }

    /// Handles a service request on a connection that the phone uses already.
    pub(crate) fn serve_again(
        &mut self,
        id: AmfUeNgapId,
        step: Step,
        request: &ServiceRequest,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let is_registered = matches!(step, Step::Registered { .. });
        self.phones.set_step(id, step);
        let Some(supi) = self.phones.supi(id).filter(|_| is_registered) else {
            return ctx.emit(|| Event::UnexpectedNas(id));
        };
        let kind = request.kind;
        ctx.emit(|| Event::ServiceRequested { phone: id, kind });
        // A user plane that comes back would have to wait for the end of a handover, but its gNB
        // has to know of it before the answer.
        self.stop_moving(id, ctx);
        if let Some(accept) = self.serve_sessions(id, supi, request, ctx) {
            self.send(id, accept, ctx);
            ctx.emit(|| Event::ServiceAccepted(id));
            self.update_slices(id, ctx);
        }
    }

    /// Ends the sessions that the phone does not have any more, and has the user planes
    /// brought back that it wants to use (§5.6.1.4.1). Returns the answer for the phone, unless
    /// it has to wait for that.
    fn serve_sessions(
        &mut self,
        id: AmfUeNgapId,
        supi: Supi,
        request: &ServiceRequest,
        ctx: &mut Ctx<'_, Self>,
    ) -> Option<ServiceAccept> {
        self.keep_sessions(id, supi, request.sessions.as_ref(), ctx);
        let wish = Wish {
            says_sessions: request.sessions.is_some(),
            uplink_data: request.uplink_data.clone(),
        };
        // What waits for it does not have to be asked for (TS 24.501 §5.6.1.4.1).
        let called = self.pages.answered(supi, ctx);
        self.activate_sessions(id, supi, Some(wish), &called, ctx)
    }

    /// Ends the sessions that the phone does not have any more, if it says which it has. The SMFs of the
    /// others may have to know where it is now.
    pub(crate) fn keep_sessions(
        &mut self,
        id: AmfUeNgapId,
        supi: Supi,
        of_phone: Option<&BTreeSet<PduSessionId>>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        self.report_new_place(id, supi, ctx);
        let Some(of_phone) = of_phone else {
            return;
        };
        for session in self.sessions.of(supi) {
            if !of_phone.contains(&session) {
                self.give_up_session(id, supi, session, ctx);
            }
        }
    }

    /// Refuses a phone that wants a service, and ends its connection (§5.6.1.5).
    pub(crate) fn refuse_service(
        &mut self,
        id: AmfUeNgapId,
        cause: GmmCause,
        sessions: Option<BTreeSet<PduSessionId>>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        self.send(
            id,
            ServiceReject {
                cause,
                sessions,
                wait: None,
            },
            ctx,
        );
        ctx.emit(|| Event::ServiceRefused { phone: id, cause });
        self.release(id, Cause::Nas(CauseNas::NormalRelease), ctx);
    }
}
