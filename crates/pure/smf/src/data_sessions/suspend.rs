//! Takes the tunnel to the gNB down when a phone loses its connection (TS 23.502 §4.2.6) or a
//! session is quiet (TS 23.502 §4.3.7), and brings it back when the phone asks for that (TS 23.502
//! §4.2.3.2).

use rusty_core_codec::{
    nas::sm::SmCause,
    sbi::nsmf::{Error, SmContextRef, ToGnb, Updated},
};
use rusty_core_node::Ctx;

use super::{Asker, Stage, open::GNB_TIMEOUT, update_error, wake::dropping_time};
use crate::{Smf, rules::PlaneChange};

impl Smf {
    /// Steps 5 and 6a: no gNB has the session any more (TS 29.502 §5.2.2.3.2.3).
    pub(super) fn suspend(&mut self, id: SmContextRef, update: Asker, ctx: &mut Ctx<'_, Self>) {
        let Some(session) = self.data_sessions.contexts.get_mut(&id) else {
            return;
        };
        match &mut session.stage {
            Stage::Connecting {
                then_suspend,
                then_activate,
                then_connect,
                ..
            } => {
                let (then_connect, then_activate) = (then_connect.take(), then_activate.take());
                let earlier = then_suspend.replace(update);
                if let Some((outdated, _, way)) = then_connect.map(|next| *next) {
                    self.answer_update(outdated, Err(way.refused(Error::SystemFailure)), ctx);
                }
                if let Some(outdated) = then_activate {
                    self.answer_update(outdated, Err(update_error(Error::SystemFailure)), ctx);
                }
                if let Some(earlier) = earlier {
                    self.answer_update(earlier, Ok(Updated::default()), ctx);
                }
            }
            Stage::Active | Stage::Activating => self.drop_tunnel(id, Some(update), None, ctx),
            Stage::Suspending {
                then_activate,
                tells_gnb,
                ..
            } => {
                *tells_gnb = false;
                if let Some(outdated) = then_activate.take() {
                    self.answer_update(outdated, Err(update_error(Error::SystemFailure)), ctx);
                }
                self.answer_update(update, Ok(Updated::default()), ctx);
            }
            // The phone did not get it, or the SMF does not learn that it did. If it has it,
            // it finds out when it comes back (TS 24.501 §5.6.1.4.1).
            Stage::Offering(_) => {
                self.answer_update(update, Ok(Updated::default()), ctx);
                self.enter(id, Stage::Suspended, None, ctx);
                self.release_from_network(id, SmCause::NetworkFailure, ctx);
            }
            Stage::Releasing(_) => self.gnb_released(id, update, ctx),
            // No gNB had it.
            Stage::Counting { .. }
            | Stage::Checking { .. }
            | Stage::Authorizing { .. }
            | Stage::Creating { .. }
            | Stage::Waiting { .. }
            | Stage::Postponed(_)
            | Stage::Suspended => self.answer_update(update, Ok(Updated::default()), ctx),
        }
    }

    /// Has the UPF keep packets for the phone instead of sending them to the gNB, and tell about
    /// the next one.
    pub(super) fn drop_tunnel(
        &mut self,
        id: SmContextRef,
        update: Option<Asker>,
        then_activate: Option<Asker>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        self.take_down(id, (update, then_activate), PlaneChange::TowardsNobody, ctx);
    }

    /// Makes these changes in the UPF, after which the session is suspended.
    pub(super) fn take_down(
        &mut self,
        id: SmContextRef,
        (update, then_activate): (Option<Asker>, Option<Asker>),
        change: PlaneChange,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let stage = Stage::Suspending {
            update,
            then_activate,
            tells_gnb: false,
        };
        self.change_and_suspend(id, stage, change, ctx);
    }

    pub(super) fn change_and_suspend(
        &mut self,
        id: SmContextRef,
        stage: Stage,
        change: PlaneChange,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let session = self.data_sessions.contexts.get(&id);
        let plane = session.and_then(|session| session.user_plane);
        self.enter(id, stage, None, ctx);
        if plane.is_none_or(|seid| self.change_plane(seid, change, ctx).is_err()) {
            self.user_plane_failed(id, SmCause::NetworkFailure, ctx);
        }
    }

    /// The phone wants to use the session again (TS 29.502 §5.2.2.3.2.2, step 2).
    pub(super) fn activate(&mut self, id: SmContextRef, update: Asker, ctx: &mut Ctx<'_, Self>) {
        let Some(session) = self.data_sessions.contexts.get_mut(&id) else {
            return;
        };
        match (&mut session.stage, &session.for_gnb) {
            (Stage::Suspended | Stage::Activating, Some(transfer)) => {
                let updated = Updated {
                    nas: None,
                    gnb: Some(ToGnb::SetUp(transfer.clone())),
                };
                self.enter(id, Stage::Activating, Some(GNB_TIMEOUT), ctx);
                self.answer_update(update, Ok(updated), ctx);
            }
            // The old tunnel goes first.
            (Stage::Active, _) => self.drop_tunnel(id, None, Some(update), ctx),
            (
                Stage::Connecting {
                    then_activate,
                    then_connect,
                    ..
                },
                _,
            ) => {
                let then_connect = then_connect.take();
                let earlier = then_activate.replace(update);
                if let Some((outdated, _, way)) = then_connect.map(|next| *next) {
                    self.answer_update(outdated, Err(way.refused(Error::SystemFailure)), ctx);
                }
                if let Some(earlier) = earlier {
                    self.answer_update(earlier, Err(update_error(Error::SystemFailure)), ctx);
                }
            }
            (
                Stage::Suspending {
                    then_activate,
                    tells_gnb,
                    ..
                },
                _,
            ) => {
                // It sets the session up again.
                *tells_gnb = false;
                if let Some(earlier) = then_activate.replace(update) {
                    self.answer_update(earlier, Err(update_error(Error::SystemFailure)), ctx);
                }
            }
            // The phone does not have it yet, or not for long.
            _ => self.answer_update(update, Err(update_error(Error::SystemFailure)), ctx),
        }
    }

    /// The UPF did what it was asked about the tunnel.
    pub(super) fn user_plane_modified(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        let session = self.data_sessions.contexts.get_mut(&id);
        match session.map(|session| (&mut session.stage, session.user_plane)) {
            Some((
                &mut Stage::Connecting {
                    update,
                    way,
                    then_suspend,
                    then_activate,
                    ref mut then_connect,
                },
                seid,
            )) => {
                let then_connect = then_connect.take();
                self.user_plane_connected(id, (update, way), ctx);
                if let Some(update) = then_suspend {
                    self.suspend(id, update, ctx);
                }
                if let Some(update) = then_activate {
                    self.activate(id, update, ctx);
                }
                if let Some((seid, next)) = seid.zip(then_connect) {
                    let (update, tunnel, way) = *next;
                    self.connect(id, seid, tunnel, (update, way), ctx);
                }
                // Unless one of these goes on.
                self.apply_policy(id, ctx);
            }
            // Step 7.
            Some((
                &mut Stage::Suspending {
                    update,
                    then_activate,
                    tells_gnb,
                },
                _,
            )) => {
                let session = self.data_sessions.contexts.get(&id);
                let drops = session.filter(|session| session.drops);
                let time = drops.map(|session| dropping_time(session.in_vain));
                self.enter(id, Stage::Suspended, time, ctx);
                if tells_gnb {
                    self.release_quiet(id, ctx);
                }
                if let Some(update) = update {
                    self.answer_update(update, Ok(Updated::default()), ctx);
                }
                if let Some(update) = then_activate {
                    self.activate(id, update, ctx);
                }
                // Packets may have come in the meantime, or still wait from before.
                self.wake_phone(id, ctx);
            }
            Some((Stage::Active, _)) => self.upf_is_ready(id, ctx),
            _ => {}
        }
    }
}
