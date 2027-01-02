//! What happens to data sessions when their SMF restarts and has none of them any more (TS 23.527
//! §6.3.2). The AMF learns it from the next answer or request of that SMF.

use rusty_core_codec::{
    ngap::AmfUeNgapId,
    sbi::{
        Life, RecoveryTime, RequestId, Response, ResponseTo,
        nsmf::{self, CreateError, CreateSmContext, UpdateError},
    },
};
use rusty_core_node::{Ctx, NodeId};
use rusty_core_types::{PduSessionId, Supi};

use crate::{Amf, Event, phones::Reach};

impl Amf {
    /// Compares when the SMF of an answer started with what is known. If it restarted, this ends
    /// what it had before.
    pub(super) fn check_creation(
        &mut self,
        smf: NodeId,
        response: &mut ResponseTo<CreateSmContext>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let (Ok(nsmf::SmContextCreated { recovery_time, .. })
        | Err(CreateError { recovery_time, .. })) = response.result;
        match self.smfs.heard(smf, recovery_time) {
            Life::Current => {}
            Life::New => self.smf_restarted(smf, (Some(response.id), recovery_time), ctx),
            // It does not have this one any more either.
            Life::Former => {
                if response.result.is_ok() {
                    response.result = Err(CreateError {
                        error: nsmf::Error::ContextNotFound,
                        nas: None,
                        recovery_time,
                    });
                }
            }
        }
    }

    /// The same for a question about a session that there was. Only an error says it, because an SMF
    /// that restarted has none of them.
    pub(super) fn check_error(
        &mut self,
        smf: NodeId,
        answered: RequestId,
        recovery_time: RecoveryTime,
        ctx: &mut Ctx<'_, Self>,
    ) {
        if self.smfs.heard(smf, recovery_time) == Life::New {
            self.smf_restarted(smf, (Some(answered), recovery_time), ctx);
        }
    }

    /// The same for what an SMF asks by itself. Returns whether that is from a former life of it.
    pub(super) fn is_from_former_life(
        &mut self,
        smf: NodeId,
        recovery_time: RecoveryTime,
        ctx: &mut Ctx<'_, Self>,
    ) -> bool {
        let life = self.smfs.heard(smf, recovery_time);
        if life == Life::New {
            self.smf_restarted(smf, (None, recovery_time), ctx);
        }
        life == Life::Former
    }

    /// Ends the sessions that an SMF had before it restarted. Then it goes on where the AMF waited
    /// for an answer about them, which may never come. The question that has its answer now is left
    /// out.
    fn smf_restarted(
        &mut self,
        smf: NodeId,
        (answered, recovery_time): (Option<RequestId>, RecoveryTime),
        ctx: &mut Ctx<'_, Self>,
    ) {
        ctx.emit(|| Event::PeerRestarted(smf));
        // All of them go first, so that nobody is told that one of them is still there.
        for (supi, session) in self.sessions.known_to(smf) {
            self.session_lost(supi, session, ctx);
        }
        for id in self.sessions.open_updates(smf) {
            if Some(id) != answered {
                let result = Err(UpdateError {
                    error: nsmf::Error::ContextNotFound,
                    nas: None,
                    gnb: None,
                    recovery_time,
                });
                self.update_answered(smf, Response::to(id, result), ctx);
            }
        }
    }

    /// The SMF does not have a session any more. The phone cannot be told at once, because only an
    /// SMF can end a session. It loses the radio part, and learns the rest when it wants to use the
    /// session (TS 24.501 §5.6.1.4.1).
    pub(super) fn session_lost(
        &mut self,
        supi: Supi,
        session: PduSessionId,
        ctx: &mut Ctx<'_, Self>,
    ) {
        self.sessions.remove(supi, session);
        ctx.emit(|| Event::SessionReleased { supi, session });
        // Otherwise this comes at the end, see `release_lost_sessions`.
        if !matches!(self.phones.reach(supi), Reach::HandingOver(_))
            && let Some(id) = self.phones.id_of(supi)
        {
            self.release_at_gnb(id, session, ctx);
        }
    }

    /// Has the gNB release the sessions that ended while the phone was about to move.
    pub(crate) fn release_lost_sessions(&mut self, id: AmfUeNgapId, ctx: &mut Ctx<'_, Self>) {
        let (Some(supi), Some(radio)) = (self.phones.supi(id), self.phones.radio(id)) else {
            return;
        };
        for session in radio.set_up() {
            if self.sessions.route(supi, session).is_none() {
                self.release_at_gnb(id, session, ctx);
            }
        }
    }
}
