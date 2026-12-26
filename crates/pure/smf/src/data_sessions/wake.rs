//! Has the AMF call a phone for which packets wait in the UPF (TS 23.502 §4.2.3.3).

use rusty_core_codec::{
    pfcp::Seid,
    sbi::{
        Request,
        namf::{self, N1N2MessageTransfer, Transferred},
        nsmf::{SmContextRef, ToGnb},
    },
};
use rusty_core_node::Ctx;

use super::{Stage, open::RETRY_AFTER};
use crate::{Smf, rules};

impl Smf {
    /// Step 2a: the UPF has the first packets for a phone that has no user plane.
    pub(crate) fn downlink_data_waits(&mut self, seid: Seid, ctx: &mut Ctx<'_, Self>) {
        let plane = self.data_sessions.user_planes.get(&seid);
        if let Some(id) = plane.and_then(|plane| plane.context) {
            self.wake_phone(id, ctx);
        }
    }

    /// Step 3a. If the session is not suspended any more, the phone is back already or the
    /// session ends.
    pub(super) fn wake_phone(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        let session = self.data_sessions.contexts.get(&id);
        let Some(session) = session.filter(|session| session.stage == Stage::Suspended) else {
            return;
        };
        let amf = session.amf;
        let asked = session
            .question
            .and_then(|id| self.data_sessions.questions.get(&id));
        match asked.map(|question| question.to) {
            // One request is enough for all flows, because all count the same.
            Some(to) if to == amf => return,
            None if session.timer.is_some() => return,
            None => {}
            // The UDM has not said yet whether the session can stay.
            Some(_) => return self.enter(id, Stage::Suspended, Some(RETRY_AFTER), ctx),
        }
        let operation = N1N2MessageTransfer {
            supi: session.supi,
            session: session.session,
            slice: session.slice,
            nas: None,
            gnb: session.for_gnb.clone().map(ToGnb::SetUp),
            skip_if_idle: false,
            notify: Some(id),
        };
        let request = |id| namf::Message::N1N2MessageTransfer(Request { id, operation }).into();
        self.ask(id, amf, request, ctx);
    }

    /// Steps 3b and 3c, while the session is still suspended.
    pub(super) fn wake_answered(
        &mut self,
        id: SmContextRef,
        result: Result<Transferred, namf::Error>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        match result {
            // The phone was connected, so the gNB has to set the session up (step 4a).
            Ok(Transferred::Initiated) => self.enter(id, Stage::Activating, None, ctx),
            // The phone comes back, or the AMF says that it does not.
            Ok(Transferred::Attempting) => {}
            // This is over soon, whatever becomes of it.
            Err(
                namf::Error::RegistrationOngoing
                | namf::Error::AlreadyPaging
                | namf::Error::InsufficientResources,
            ) => self.enter(id, Stage::Suspended, Some(RETRY_AFTER), ctx),
            Ok(Transferred::Skipped) | Err(_) => self.phone_not_reached(id, ctx),
        }
    }

    /// Step 5: the UPF drops what waits. The next packet makes the AMF call the phone again.
    pub(super) fn phone_not_reached(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        let session = self.data_sessions.contexts.get(&id);
        if session.is_some_and(|session| session.stage == Stage::Suspended) {
            self.take_down(id, (None, None), rules::give_up_waiting(), ctx);
        }
    }
}
