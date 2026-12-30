//! How gNBs protect the packets of a data session on the radio (TS 33.501 §6.6.1).

use rusty_core_codec::{
    nas::sm::SmCause,
    ngap::{Cause, CauseRadioNetwork, SetupRequestTransfer},
    sbi::nsmf::{SmContextRef, Updated},
    session::{Protected, SecurityPolicy},
};
use rusty_core_node::Ctx;

use super::{Asker, DataSession};
use crate::{Event, Smf};

/// Whether a gNB refused a session because it cannot protect it as required. It has no other reason
/// to use these causes.
pub(super) const fn is_unprotected(cause: Cause) -> bool {
    matches!(
        cause,
        Cause::RadioNetwork(
            CauseRadioNetwork::UpIntegrityProtectionNotPossible
                | CauseRadioNetwork::UpConfidentialityProtectionNotPossible
        )
    )
}

impl DataSession {
    /// What gNBs are told, which stays the same for the life of the session (TS 23.501 §5.10.3).
    pub(super) fn security(&self) -> Option<SecurityPolicy> {
        let for_gnb = self.for_gnb.as_ref()?;
        SetupRequestTransfer::decode(&for_gnb.0).ok()?.security
    }
}

impl Smf {
    /// Takes note of what a gNB says that it does. Returns whether it may serve the session, which
    /// also holds if it says nothing.
    pub(super) fn accepts_protection(
        &self,
        id: SmContextRef,
        protected: Option<Protected>,
        ctx: &mut Ctx<'_, Self>,
    ) -> bool {
        let session = self.data_sessions.contexts.get(&id);
        let wanted = session.and_then(|session| Some((session, session.security()?.wanted)));
        let Some((protected, (session, wanted))) = protected.zip(wanted) else {
            return true;
        };
        let is_accepted = wanted.accepts(protected);
        if is_accepted && !wanted.is_fulfilled_by(protected) {
            ctx.emit(|| Event::LessProtected {
                supi: session.supi,
                session: session.session,
                protected,
            });
        }
        is_accepted
    }

    pub(super) fn tell_unprotected(&self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        if let Some(session) = self.data_sessions.contexts.get(&id) {
            let (supi, session) = (session.supi, session.session);
            ctx.emit(|| Event::CannotProtect { supi, session });
        }
    }

    /// The gNB of the phone does not take the session, so it ends (TS 23.502 §4.2.3.2 and
    /// §4.9.1.2.2).
    pub(super) fn release_unprotected(
        &mut self,
        id: SmContextRef,
        update: Asker,
        ctx: &mut Ctx<'_, Self>,
    ) {
        self.tell_unprotected(id, ctx);
        self.answer_update(update, Ok(Updated::default()), ctx);
        self.release_without_gnb(id, SmCause::NetworkFailure, ctx);
    }
}
