//! Mobility and periodic registration update (TS 24.501 §5.5.1.3): a registered phone tells what
//! changed, or that it is still there, and stays registered.

use alloc::vec::Vec;

use rusty_core_codec::{
    nas::{GmmCause, RefusedSlice, RegistrationKind, RegistrationRequest},
    ngap::AmfUeNgapId,
};
use rusty_core_node::Ctx;
use rusty_core_types::{Gather as _, Snssai, collections::BTreeSet};

use crate::{
    Amf,
    admission::Admission,
    phones::{Profile, Registration, Repaired, Request},
    refusal::no_slices,
    registration::octets_of,
    slices,
};
use rusty_core_crypto::key::KGnb;

impl Amf {
    /// Handles an update that was protected with the keys of the phone (§5.5.1.3.4). The
    /// sessions stay that the phone still has, except those in slices that it cannot use where it
    /// is now. These end once the phone has confirmed the update (TS 23.501 §5.15.5.2.2).
    ///
    /// The UDM knows already that this AMF serves the phone. What it says about the phone is
    /// not asked for again, so the phone gets no other slices than before, unless there is an
    /// NSSF.
    pub(crate) fn update_registration(
        &mut self,
        id: AmfUeNgapId,
        update: &RegistrationRequest,
        key_set: u8,
        ctx: &mut Ctx<'_, Self>,
    ) {
        // The phone registers from the start then (§5.5.1.3.5).
        let refusal = GmmCause::UeIdentityCannotBeDerived;
        let (Some(profile), Some(supi)) = (self.phones.take_profile(id), self.phones.supi(id))
        else {
            return self.reject(id, refusal, ctx);
        };
        let Profile {
            mut capability,
            mut reads_extended_refusals,
            registration,
        } = profile;
        // It names no capability in a periodic one (§8.2.6.3).
        if update.kind != RegistrationKind::PeriodicUpdate {
            reads_extended_refusals = update.reads_extended_refusals;
        }
        if update.security_capability.is_some() {
            capability = match self.check_capability(update) {
                Ok(capability) => capability,
                Err(cause) => return self.reject(id, cause, ctx),
            };
        }
        // The phone learns its slices from the answer to this instead.
        self.stop_slice_change(id, ctx);
        let requested = if update.kind == RegistrationKind::PeriodicUpdate {
            // It names no slices (§8.2.6.5), so the phone still wants the same.
            let entitlement = self.phones.entitlement(id);
            entitlement.map_or_else(Vec::new, |it| it.wanted.clone())
        } else {
            update.requested_slices.clone().unwrap_or_default()
        };
        let available = self.slices_at(id);
        let AfterUpdate {
            allowed: allowed_slices,
            default,
            refused: mut refused_slices,
        } = self.slices_after_update(id, &registration, &requested, &available);
        if update.kind == RegistrationKind::PeriodicUpdate {
            // It is not refused anew what it waits for. Another reason would end its time to wait.
            let full = self.full_for(id);
            refused_slices.retain(|refused| !full.contains(&refused.slice));
        }
        let mut request = Request {
            capability,
            old_key_set: Some(key_set),
            slices: requested,
            refused_slices,
            reads_extended_refusals,
            resend: false,
            whole: octets_of(update),
            says_sessions: update.sessions.is_some(),
            repaired: Repaired::default(),
            registered: None,
        };
        let Some(default_slice) = default else {
            if self.phones.entitlement(id).is_none() {
                return self.reject(id, refusal, ctx);
            }
            return self.reject_slices(id, no_slices(&request.slices), &request, ctx);
        };
        let Some(k_gnb) = self.phones.security(id).map(|security| security.k_gnb()) else {
            return;
        };
        self.service_request_ended(id);
        self.keep_sessions(id, supi, update.sessions.as_ref(), ctx);
        self.pages.hold(supi, ctx);
        request.registered = Some(Registration {
            allowed_slices: allowed_slices.clone(),
            default_slice,
            ..registration
        });
        if self.config.nsacf.is_some()
            && let Some(entitlement) = self.phones.entitlement(id)
        {
            let subscribed = entitlement.subscribed.clone();
            let mut admission = Admission::new(request, allowed_slices, subscribed);
            admission.names_slices = update.kind != RegistrationKind::PeriodicUpdate;
            return self.admit(id, admission, &k_gnb, ctx);
        }
        self.accept(id, request, (allowed_slices, default_slice), &k_gnb, ctx);
    }

    /// Accepts an update once it is certain which slices have room for the phone.
    pub(crate) fn accept_update(
        &mut self,
        id: AmfUeNgapId,
        admission: Admission,
        k_gnb: &KGnb,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Admission {
            mut request,
            allowed,
            subscribed,
            ..
        } = admission;
        let Some(default_slice) = slices::for_sessions(&allowed, &subscribed) else {
            return self.reject_slices(id, no_slices(&request.slices), &request, ctx);
        };
        if let Some(registered) = &mut request.registered {
            registered.allowed_slices.clone_from(&allowed);
            registered.default_slice = default_slice;
        }
        self.accept(id, request, (allowed, default_slice), k_gnb, ctx);
    }

    /// The slices that the phone gets where it is now.
    fn slices_after_update(
        &mut self,
        id: AmfUeNgapId,
        registration: &Registration,
        requested: &[Snssai],
        available: &BTreeSet<Snssai>,
    ) -> AfterUpdate {
        let area = (self.phones.connection(id)).map(|connection| connection.tracking_area);
        if let Some(entitlement) = self.phones.entitlement(id) {
            let of_network = &self.config.slices;
            entitlement.ask(requested, &registration.allowed_slices, of_network);
            entitlement.area = area.unwrap_or(entitlement.area);
            // Until the phone confirms the answer, which can be lost.
            entitlement.is_in_doubt = true;
            let subscribed = &entitlement.subscribed;
            let counted = self.config.nsacf.as_ref();
            // It may get slices that it did not ask for, but is only refused those that it asked for
            // (§5.5.1.3.4).
            let in_network = slices::in_network(subscribed, of_network);
            let allowed = slices::choose(subscribed, &entitlement.wanted, available, counted);
            return AfterUpdate {
                default: slices::for_sessions(&allowed, subscribed),
                refused: slices::refused(requested, &in_network, available),
                allowed,
            };
        }
        let had: BTreeSet<_> = registration.allowed_slices.iter().copied().gather();
        // The AMF does not know why the phone did not get other slices, so it does not name them.
        let requested = requested.iter().copied();
        let requested: Vec<_> = requested.filter(|slice| had.contains(slice)).collect();
        let mut allowed = registration.allowed_slices.clone();
        allowed.retain(|slice| available.contains(slice));
        let default = Some(registration.default_slice).filter(|slice| allowed.contains(slice));
        AfterUpdate {
            default: default.or_else(|| allowed.first().copied()),
            refused: slices::refused(&requested, &had, available),
            allowed,
        }
    }
}

/// The slices of a phone that updated its registration.
struct AfterUpdate {
    allowed: Vec<Snssai>,
    /// `None` if the phone gets no slice.
    default: Option<Snssai>,
    refused: Vec<RefusedSlice>,
}
