//! How the AMF refuses a phone, and with which cause.

use rusty_core_codec::{
    nas::{AuthenticationReject, GmmCause, RegistrationReject, SecurityContext},
    ngap::{AmfUeNgapId, CauseNas},
    sbi::{nausf, nudm},
};
use rusty_core_node::Ctx;

use crate::{Amf, Event, Failure};

impl Amf {
    /// Ends a registration with a Registration Reject (§5.5.1.2.5).
    pub(crate) fn reject(
        &mut self,
        id: AmfUeNgapId,
        cause: GmmCause,
        security: Option<&mut SecurityContext>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let message = RegistrationReject { cause };
        match security {
            Some(security) => self.send_protected(id, message, security, ctx),
            None => self.send_plain(id, message, ctx),
        }
        let reason = Failure::Rejected(cause);
        ctx.emit(|| Event::NotRegistered { phone: id, reason });
        self.release(id, CauseNas::NormalRelease, ctx);
    }

    /// Ends a registration with an Authentication Reject (§5.4.1.3.5).
    pub(crate) fn reject_authentication(&mut self, id: AmfUeNgapId, ctx: &mut Ctx<'_, Self>) {
        self.send_plain(id, AuthenticationReject, ctx);
        let reason = Failure::Authentication;
        ctx.emit(|| Event::NotRegistered { phone: id, reason });
        self.release(id, CauseNas::AuthenticationFailure, ctx);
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
        // "The identity of the phone is not acceptable" (TS 24.501 §A.1).
        nausf::Error::UserNotFound | nausf::Error::UnsupportedProtectionScheme => {
            GmmCause::IllegalUe
        }
        // Not the fault of the phone, so it may try again.
        nausf::Error::AvGenerationProblem
        | nausf::Error::UpstreamServerError
        | nausf::Error::ContextNotFound => GmmCause::ProtocolErrorUnspecified,
    }
}

/// Why a phone is refused that the UDM does not serve (TS 29.524 §4.4).
pub(crate) fn refusal_by_udm(error: nudm::Error) -> GmmCause {
    match error {
        nudm::Error::UserNotFound => GmmCause::IllegalUe,
        // The clause has no cause for a wrong scheme or a failure. The other is only an
        // answer to an SMF.
        nudm::Error::DataNotFound
        | nudm::Error::UnsupportedProtectionScheme
        | nudm::Error::SystemFailure => GmmCause::ProtocolErrorUnspecified,
    }
}
