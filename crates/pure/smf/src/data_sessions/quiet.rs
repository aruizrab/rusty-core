//! Takes the user plane of a session down when nothing went through it for a while, although the
//! phone is connected (TS 23.502 §4.3.7). The phone and the network bring it back as after a sleep.

use rusty_core_codec::{
    ngap::{Cause, CauseRadioNetwork, ReleaseCommandTransfer},
    pfcp::Seid,
    sbi::{
        Request,
        namf::{self, N1N2MessageTransfer},
        nsmf::{SmContextRef, ToGnb},
    },
};
use rusty_core_node::Ctx;

use super::{Asker, Stage, modification::Policy};
use crate::{Event, Smf, rules::PlaneChange};

impl Smf {
    /// Step 1: the UPF says that a session is quiet. It says so once, until another packet comes or
    /// the session gets a new tunnel.
    pub(crate) fn nothing_was_sent(&mut self, seid: Seid, ctx: &mut Ctx<'_, Self>) {
        let plane = self.data_sessions.user_planes.get(&seid);
        let Some(id) = plane.and_then(|plane| plane.context) else {
            return;
        };
        if let Some(session) = self.data_sessions.contexts.get_mut(&id) {
            // In the other stages, there is no user plane, or there will be a new tunnel.
            session.is_quiet = session.stage == Stage::Active;
            self.rest_if_quiet(id, ctx);
        }
    }

    /// Something that kept the session busy is over, whatever came of it. It may leave the session
    /// in another stage, where nothing of this applies.
    pub(super) fn goes_on(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        self.apply_policy(id, ctx);
        self.rest_if_quiet(id, ctx);
    }

    /// Step 4. A handover and a change of the policy go first.
    pub(super) fn rest_if_quiet(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        let session = self.data_sessions.contexts.get(&id);
        let Some(session) = session.filter(|session| {
            let policy = session.policy.as_deref();
            let is_changing = policy.is_some_and(Policy::is_changing);
            session.is_quiet && session.handover.is_none() && !is_changing
        }) else {
            return;
        };
        let (supi, number) = (session.supi, session.session);
        ctx.emit(|| Event::DataSessionQuiet {
            supi,
            session: number,
        });
        let stage = Stage::Suspending {
            update: None,
            then_activate: None,
            tells_gnb: true,
        };
        self.change_and_suspend(id, stage, PlaneChange::TowardsNobody, ctx);
    }

    /// Step 9: the gNB let go of a session. If the phone came there only after the SMF wanted that, the
    /// session has a tunnel again, which then leads nowhere.
    pub(super) fn gnb_let_go(&mut self, id: SmContextRef, update: Asker, ctx: &mut Ctx<'_, Self>) {
        let session = self.data_sessions.contexts.get(&id);
        let stage = session.map(|session| &session.stage);
        if let Some(Stage::Active | Stage::Connecting { .. }) = stage {
            self.suspend(id, update, ctx);
        } else {
            self.gnb_released(id, update, ctx);
        }
    }

    /// Step 5. If this gets lost, packets from the phone still arrive. The gNB then refuses the first
    /// set-up for the packets that wait, but not the next one.
    pub(super) fn release_quiet(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        let Some(session) = self.data_sessions.contexts.get(&id) else {
            return;
        };
        // The closest one of TS 38.413 §9.3.1.2. Encoding never fails.
        let cause = Cause::RadioNetwork(CauseRadioNetwork::UserInactivity);
        let transfer = ReleaseCommandTransfer { cause }.encode().ok();
        let operation = N1N2MessageTransfer {
            supi: session.supi,
            session: session.session,
            context: id,
            slice: session.slice,
            nas: None,
            gnb: transfer.map(ToGnb::Release),
            skip_if_idle: true,
            notify: None,
            recovery_time: self.recovery_time,
        };
        let request = |id| namf::Message::N1N2MessageTransfer(Request { id, operation }).into();
        self.tell(session.amf, request, ctx);
    }
}
