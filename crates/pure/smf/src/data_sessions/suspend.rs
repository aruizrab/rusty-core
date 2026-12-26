//! Takes the tunnel to the gNB down when a phone loses its connection (TS 23.502 §4.2.6).

use rusty_core_codec::{
    nas::sm::SmCause,
    sbi::nsmf::{SmContextRef, Updated},
};
use rusty_core_node::Ctx;

use super::{Asker, Stage, answer_update};
use crate::{Smf, rules};

impl Smf {
    /// Steps 5 and 6a: no gNB has the session any more (TS 29.502 §5.2.2.3.2.3).
    pub(super) fn suspend(&mut self, id: SmContextRef, update: Asker, ctx: &mut Ctx<'_, Self>) {
        let Some(session) = self.data_sessions.contexts.get_mut(&id) else {
            return;
        };
        match &mut session.stage {
            Stage::Connecting { then_suspend, .. } => {
                if let Some(earlier) = then_suspend.replace(update) {
                    answer_update(earlier, Ok(Updated::default()), ctx);
                }
            }
            Stage::Active => {
                let plane = session.user_plane;
                self.enter(id, Stage::Suspending { update }, None, ctx);
                let asked = plane.is_some_and(|seid| {
                    let changes = rules::towards_nobody();
                    self.modify(seid, changes, ctx).is_ok()
                });
                if !asked {
                    self.user_plane_failed(id, SmCause::NetworkFailure, ctx);
                }
            }
            // The phone did not get it, or the SMF does not learn that it did. If it has it,
            // it finds out when it comes back (TS 24.501 §5.6.1.4.1).
            Stage::Offering(_) => {
                answer_update(update, Ok(Updated::default()), ctx);
                self.enter(id, Stage::Suspended, None, ctx);
                self.release_from_network(id, SmCause::NetworkFailure, ctx);
            }
            Stage::Releasing(_) => self.gnb_released(id, update, ctx),
            // No gNB had it.
            Stage::Checking { .. }
            | Stage::Creating { .. }
            | Stage::Postponed(_)
            | Stage::Suspending { .. }
            | Stage::Suspended => answer_update(update, Ok(Updated::default()), ctx),
        }
    }

    /// The UPF did what it was asked about the tunnel.
    pub(super) fn user_plane_modified(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        let session = self.data_sessions.contexts.get(&id);
        match session.map(|session| &session.stage) {
            Some(&Stage::Connecting {
                update,
                then_suspend,
            }) => {
                self.user_plane_connected(id, update, ctx);
                if let Some(update) = then_suspend {
                    self.suspend(id, update, ctx);
                }
            }
            // Step 7.
            Some(&Stage::Suspending { update }) => {
                self.enter(id, Stage::Suspended, None, ctx);
                answer_update(update, Ok(Updated::default()), ctx);
            }
            _ => {}
        }
    }
}
