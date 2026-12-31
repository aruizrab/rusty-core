//! Has the AMF call a phone for which packets wait in the UPF (TS 23.502 §4.2.3.3).

use core::time::Duration;

use rusty_core_codec::{
    pfcp::Seid,
    sbi::{
        Request, RequestId,
        namf::{self, N1N2MessageTransfer, Transferred},
        nsmf::{SmContextRef, ToGnb},
    },
};
use rusty_core_node::{Ctx, NodeId};

use super::{
    Asker, Stage,
    open::{GNB_TIMEOUT, RETRY_AFTER},
};
use crate::{Smf, rules::PlaneChange};

/// After how long without a word of the AMF, or of the phone, the SMF asks again. Our choice. By
/// then the AMF has given up, and a message was lost.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);

/// For how long the UPF drops packets after a gNB could not set the session up for the first time. Each
/// further time is twice as long. These times are our choice.
const FIRST_WAIT: Duration = Duration::from_secs(10);
/// For how long at most.
const LONGEST_WAIT: Duration = Duration::from_mins(1);

impl Smf {
    /// Step 2a: the UPF has the first packets for a phone that has no user plane. It does not
    /// repeat that, so the SMF remembers it until the packets are gone.
    pub(crate) fn downlink_data_waits(&mut self, seid: Seid, ctx: &mut Ctx<'_, Self>) {
        let plane = self.data_sessions.user_planes.get(&seid);
        let Some(id) = plane.and_then(|plane| plane.context) else {
            return;
        };
        let session = self.data_sessions.contexts.get_mut(&id);
        if let Some(session) = session.filter(|session| session.stage != Stage::Active) {
            session.data_waits = true;
            self.wake_phone(id, ctx);
        }
    }

    /// Step 3a. If the session is not suspended any more, the phone is back already or the
    /// session ends.
    pub(super) fn wake_phone(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        let session = self.data_sessions.contexts.get(&id);
        let Some(session) = session.filter(|session| {
            // While the timer runs, the AMF is on it. One request is enough for all flows,
            // because all count the same.
            session.stage == Stage::Suspended && session.data_waits && session.timer.is_none()
        }) else {
            return;
        };
        let operation = N1N2MessageTransfer {
            supi: session.supi,
            session: session.session,
            context: id,
            slice: session.slice,
            nas: None,
            gnb: session.for_gnb.clone().map(ToGnb::SetUp),
            skip_if_idle: false,
            notify: Some(id),
            recovery_time: self.recovery_time,
        };
        let request = |id| namf::Message::N1N2MessageTransfer(Request { id, operation }).into();
        let call = self.tell(session.amf, request, ctx);
        self.data_sessions.calls.insert(call, id);
        let session = self.data_sessions.contexts.get_mut(&id);
        if let Some(old) = session.and_then(|session| session.call.replace(call)) {
            self.data_sessions.calls.remove(&old);
        }
        self.enter(id, Stage::Suspended, Some(CALL_TIMEOUT), ctx);
    }

    /// The session about which an AMF gives this answer, if it is one to [`Self::wake_phone`].
    pub(super) fn call_answered(&mut self, from: NodeId, call: RequestId) -> Option<SmContextRef> {
        let id = *self.data_sessions.calls.get(&call)?;
        if !self.is_known_to(from, id) {
            return None;
        }
        self.data_sessions.calls.remove(&call);
        self.data_sessions.contexts.get_mut(&id)?.call = None;
        Some(id)
    }

    /// Steps 3b and 3c.
    pub(super) fn wake_answered(
        &mut self,
        id: SmContextRef,
        result: Result<Transferred, namf::Error>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let session = self.data_sessions.contexts.get(&id);
        if session.is_none_or(|session| session.stage != Stage::Suspended) {
            return;
        }
        match result {
            // The phone was connected, so the gNB has to set the session up (step 4a).
            Ok(Transferred::Initiated) => self.enter(id, Stage::Activating, Some(GNB_TIMEOUT), ctx),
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

    /// The gNB says what became of a session. If the AMF has not answered yet that it asked the
    /// gNB, that answer is late or lost.
    pub(super) fn gnb_was_asked(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        let session = self.data_sessions.contexts.get(&id);
        if session.is_some_and(|it| it.stage == Stage::Suspended && it.call.is_some()) {
            self.enter(id, Stage::Activating, Some(GNB_TIMEOUT), ctx);
        }
    }

    /// Step 5: the UPF drops what waits. The next packet makes the AMF call the phone again.
    pub(super) fn phone_not_reached(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        let session = self.data_sessions.contexts.get_mut(&id);
        if let Some(session) = session.filter(|session| session.stage == Stage::Suspended) {
            session.data_waits = false;
            self.take_down(id, (None, None), PlaneChange::GiveUpWaiting, ctx);
        }
    }

    /// The gNB could not bring the session back, for example because it does not reach the UPF. The next
    /// packet would most likely end the same. So the UPF drops all and says nothing for a while, as
    /// TS 23.502 §4.2.3.3, step 3c, allows for a phone that the AMF does not reach.
    pub(super) fn drop_for_a_while(
        &mut self,
        id: SmContextRef,
        update: Asker,
        ctx: &mut Ctx<'_, Self>,
    ) {
        if let Some(session) = self.data_sessions.contexts.get_mut(&id) {
            session.data_waits = false;
            session.in_vain = session.in_vain.saturating_add(1);
            session.drops = true;
        }
        self.take_down(id, (Some(update), None), PlaneChange::Drop, ctx);
    }

    /// The phone is at another gNB than the one that could not bring the session back.
    pub(super) fn phone_moved(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        let Some(session) = self.data_sessions.contexts.get_mut(&id) else {
            return;
        };
        // If the UPF has not said yet that it drops packets, that then ends at once.
        session.in_vain = 0;
        if session.drops && session.stage == Stage::Suspended {
            self.stop_dropping(id, ctx);
        }
    }

    /// The next packet makes the AMF call the phone again.
    pub(super) fn stop_dropping(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        if let Some(session) = self.data_sessions.contexts.get_mut(&id) {
            session.drops = false;
            session.data_waits = false;
        }
        self.drop_tunnel(id, None, None, ctx);
    }
}

/// For how long the UPF drops packets, after so many times in a row.
pub(super) fn dropping_time(in_vain: u8) -> Duration {
    let factor = (1 << in_vain.min(4)) / 2;
    FIRST_WAIT.saturating_mul(factor).min(LONGEST_WAIT)
}
