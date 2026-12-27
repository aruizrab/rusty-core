//! Mobility registration update (TS 24.501 §5.5.1.3): a registered phone tells what changed,
//! and stays registered.

use alloc::collections::BTreeSet;

use rusty_core_codec::{
    nas::{GmmCause, RegistrationRequest},
    ngap::AmfUeNgapId,
};
use rusty_core_node::Ctx;

use crate::{
    Amf,
    phones::{Profile, Registration, Repaired, Request},
    registration::octets_of,
    slices,
};

impl Amf {
    /// Handles an update that was protected with the keys of the phone (§5.5.1.3.4). The
    /// sessions stay that the phone still has.
    ///
    /// The UDM knows already that this AMF serves the phone. What it says about the phone is
    /// not asked for again, so the phone gets no other slices than before.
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
            registration,
        } = profile;
        if update.security_capability.is_some() {
            capability = match self.check_capability(update) {
                Ok(capability) => capability,
                Err(cause) => return self.reject(id, cause, ctx),
            };
        }
        let available = self.slices_at(id);
        // The AMF does not know why the phone did not get other slices, so it does not name them.
        let mut requested = update.requested_slices.clone().unwrap_or_default();
        let in_network: BTreeSet<_> = registration.allowed_slices.iter().copied().collect();
        requested.retain(|slice| in_network.contains(slice));
        let refused_slices = slices::refused(&requested, &in_network, &available);
        let mut allowed_slices = registration.allowed_slices.clone();
        allowed_slices.retain(|slice| available.contains(slice));
        let default_slice = if allowed_slices.contains(&registration.default_slice) {
            Some(registration.default_slice)
        } else {
            allowed_slices.first().copied()
        };
        let Some(default_slice) = default_slice else {
            return self.reject(id, refusal, ctx);
        };
        let Some(k_gnb) = self.phones.security(id).map(|security| security.k_gnb()) else {
            return;
        };
        self.keep_sessions(id, supi, update.sessions.as_ref(), ctx);
        self.pages.hold(supi, ctx);
        let request = Request {
            capability,
            old_key_set: Some(key_set),
            slices: update.requested_slices.clone().unwrap_or_default(),
            refused_slices,
            resend: false,
            whole: octets_of(update),
            says_sessions: update.sessions.is_some(),
            repaired: Repaired::default(),
            registered: Some(Registration {
                allowed_slices: allowed_slices.clone(),
                default_slice,
                ..registration
            }),
        };
        self.accept(id, request, (allowed_slices, default_slice), &k_gnb, ctx);
    }
}
