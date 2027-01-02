//! How the AMF refuses a phone, and with which cause (TS 24.501 §5.5.1.2.5).

use rusty_core_codec::{
    eap,
    nas::{AuthenticationReject, GmmCause, RegistrationReject},
    ngap::{AmfUeNgapId, Cause, CauseNas},
    sbi::{nausf, nudm},
};
use rusty_core_node::Ctx;
use rusty_core_types::Snssai;

use crate::{
    Amf, Event, Failure,
    phones::{Request, Step},
};

impl Amf {
    /// Ends a registration with a Registration Reject (§5.5.1.2.5). The phone has to
    /// start from the beginning.
    pub(crate) fn reject(&mut self, id: AmfUeNgapId, cause: GmmCause, ctx: &mut Ctx<'_, Self>) {
        self.reject_with(id, RegistrationReject::new(cause), ctx);
    }

    /// Like [`Self::reject`], and tells the phone which slices it may not use.
    pub(crate) fn reject_slices(
        &mut self,
        id: AmfUeNgapId,
        cause: GmmCause,
        request: &Request,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let reject = RegistrationReject {
            cause,
            refused_slices: request.refused_slices.clone(),
            extended_refusals: request.is_refused_at_length(),
            wait: None,
        };
        self.reject_with(id, reject, ctx);
    }

    fn reject_with(
        &mut self,
        id: AmfUeNgapId,
        reject: RegistrationReject,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let cause = reject.cause;
        self.send(id, reject, ctx);
        let reason = Failure::Rejected(cause);
        ctx.emit(|| Event::NotRegistered { phone: id, reason });
        self.phones.forget_keys(id);
        self.release(id, Cause::Nas(CauseNas::NormalRelease), ctx);
    }

    /// Ends a step in which another function cannot help. A phone that only gets new
    /// keys stays registered with those that it has.
    pub(crate) fn refuse(
        &mut self,
        id: AmfUeNgapId,
        step: &Step,
        cause: GmmCause,
        ctx: &mut Ctx<'_, Self>,
    ) {
        match (step.request(), step.registration()) {
            (Some(request), Some(registration)) => {
                let step = Step::Registered {
                    request: request.clone(),
                    registration: registration.clone(),
                };
                self.enter(id, step, ctx);
            }
            _ => self.reject(id, cause, ctx),
        }
    }

    /// Refuses a phone that did not prove who it is, with an Authentication Reject
    /// (§5.4.1.2.3A and §5.4.1.3.5). `eap` is what the home network says about it with EAP.
    pub(crate) fn reject_authentication(
        &mut self,
        id: AmfUeNgapId,
        eap: Option<eap::Packet>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        self.send(id, AuthenticationReject { eap }, ctx);
        let reason = Failure::Authentication;
        ctx.emit(|| Event::NotRegistered { phone: id, reason });
        self.phones.forget_keys(id);
        self.release(id, Cause::Nas(CauseNas::AuthenticationFailure), ctx);
    }
}

/// Why a phone is refused for which there are no slices where it is.
///
/// Cause 62 is only for a phone that asked for slices (§A.3). For another, we choose the cause
/// that makes it look for a better area.
pub(crate) const fn no_slices(requested: &[Snssai]) -> GmmCause {
    if requested.is_empty() {
        GmmCause::NoSuitableCells
    } else {
        GmmCause::NoNetworkSlicesAvailable
    }
}

/// Why a phone is refused that the AUSF does not authenticate.
///
/// TS 29.524 §4.2.2.2 has no cause for most of these, because it expects an
/// Authentication Reject. But a phone drops that before it answered a challenge
/// (TS 24.501 §5.4.1.3.7 m), so it would never learn that it was refused.
pub(crate) fn refusal_by_ausf(error: nausf::Error) -> GmmCause {
    match error {
        nausf::Error::ServingNetworkNotAuthorized => GmmCause::ServingNetworkNotAuthorized,
        // "The identity of the phone is not acceptable" (TS 24.501 §A.1). The phone does not
        // learn whether its SUCI could be read.
        nausf::Error::UserNotFound
        | nausf::Error::UnsupportedProtectionScheme
        | nausf::Error::InvalidPublicKeyId
        | nausf::Error::InvalidSchemeOutput => GmmCause::IllegalUe,
        // Not the fault of the phone. No cause says so, and with this one it waits for 12 minutes
        // (TS 24.501 §5.5.1.2.7 d). Cause 22 would not be better: it is for congestion, and
        // without protection the phone chooses the time itself (§5.5.1.2.5).
        nausf::Error::AvGenerationProblem
        | nausf::Error::UpstreamServerError
        | nausf::Error::ContextNotFound => GmmCause::ProtocolErrorUnspecified,
    }
}

/// Why a phone is refused that the UDM does not serve (TS 29.524 §4.4).
pub(crate) fn refusal_by_udm(error: nudm::Error) -> GmmCause {
    match error {
        nudm::Error::UserNotFound => GmmCause::IllegalUe,
        // The clause has no cause for a SUCI that cannot be read or a failure. The others are only
        // answers to an SMF, or to an AMF that does not serve the phone any more.
        nudm::Error::DataNotFound
        | nudm::Error::DnnNotAllowed
        | nudm::Error::ContextNotFound
        | nudm::Error::InvalidGuami
        | nudm::Error::UnsupportedProtectionScheme
        | nudm::Error::InvalidPublicKeyId
        | nudm::Error::InvalidSchemeOutput
        | nudm::Error::SystemFailure => GmmCause::ProtocolErrorUnspecified,
    }
}
