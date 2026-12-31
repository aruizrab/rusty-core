//! Path switch (TS 23.502 §4.9.1.2, TS 38.413 §8.4.4): a phone moved to another gNB, and the two
//! gNBs arranged that between them. The AMF learns it afterwards.
//!
//! The connection belongs to the new gNB at once, because the old one has forgotten the phone or is
//! about to. What others have for the phone waits until the SMFs have answered.

use alloc::vec::Vec;

use rusty_core_codec::{
    ngap::{
        AmfUeNgapId, Cause, CauseRadioNetwork, CriticalityDiagnostics, PathNotSwitchedTransfer,
        PathSwitchRequest, PathSwitchRequestAcknowledge, PathSwitchRequestFailure, RanUeNgapId,
        SessionItem, Transfer,
    },
    sbi::{
        RequestId,
        nsmf::{FromGnb, ToGnb, UpdateError, Updated, UserPlaneState},
    },
};
use rusty_core_node::{Ctx, NodeId, TimerId};
use rusty_core_types::{PduSessionId, Supi};
use serde::{Deserialize, Serialize};

use crate::{
    Amf, Event, Timer,
    handover::{NOT_NOW, SMF_TIMEOUT},
    n2::{send_error, send_ngap},
    phones::Connection,
};

const UNSPECIFIED: Cause = Cause::RadioNetwork(CauseRadioNetwork::Unspecified);

/// A path switch that is under way.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PathSwitch {
    timer: TimerId,
    /// What the SMFs have not answered yet.
    questions: Vec<(RequestId, PduSessionId)>,
    /// What the new gNB is told about its sessions.
    switched: Vec<SessionItem>,
    released: Vec<SessionItem>,
    /// Whether the new gNB does not know right which algorithms the phone supports.
    has_wrong_capabilities: bool,
    /// What was not understood in its request, which the answer has to say (TS 38.413 §10.3.4.2).
    ignored: Option<CriticalityDiagnostics>,
}

impl PathSwitch {
    /// Whether it waits for this answer of an SMF.
    pub(crate) fn waits_for(&self, question: RequestId) -> bool {
        self.questions.iter().any(|(other, _)| *other == question)
    }
}

impl Amf {
    /// Steps 1b and 2.
    pub(crate) fn path_switch_requested(
        &mut self,
        gnb: NodeId,
        request: PathSwitchRequest,
        ignored: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let (id, ran_id) = (request.amf_ue_id, request.ran_ue_id);
        // The gNB gives a number again only if it has forgotten the phone that had it. If this phone
        // has it, the request came twice.
        for other in self.phones.named(gnb, None, Some(ran_id)) {
            if other != id {
                self.forget(other, ctx);
            }
        }
        let Some(old) = self.phones.connection(id) else {
            // The other elements of the failure would be about a phone that the AMF does not know.
            let cause = Cause::RadioNetwork(CauseRadioNetwork::UnknownLocalUeNgapId);
            send_error(gnb, id, ran_id, cause, None, ctx);
            return ctx.emit(|| Event::WrongPhone(cause));
        };
        let connection = Connection {
            gnb,
            ran_id,
            tracking_area: request.location.map_or(old.tracking_area, |it| it.tai),
        };
        if self.phones.is_being_removed(id) {
            // The phone still has to hear it (TS 24.501 §5.5.2.3). With a refusal, the gNB would
            // let it go before that. The AMF releases the connection once the phone has answered.
            self.phones.change_gnb(id, connection, &[], ctx.now());
            return self.repeat_not_delivered(id, ctx);
        }
        let sessions: Vec<_> = request.sessions.iter().map(|item| item.session).collect();
        let is_repeated =
            |(place, session): (usize, &PduSessionId)| sessions[..place].contains(session);
        let supi = self.phones.supi(id).filter(|_| self.phones.can_switch(id));
        let is_doubled = sessions.iter().enumerate().any(is_repeated);
        if (old.gnb, old.ran_id) == (gnb, ran_id)
            && !is_doubled
            && (supi.is_none() || !self.can_confirm(id, &sessions))
        {
            // The path is there already. If the gNB still waits for an answer, it asks again.
            return ctx.emit(|| Event::Ignored);
        }
        let cause = if is_doubled {
            // TS 38.413 §8.4.4.4.
            CauseRadioNetwork::MultiplePduSessionIdInstances
        } else if let Some(supi) = supi {
            return self.switch_path(id, supi, connection, request, ignored, ctx);
        } else {
            CauseRadioNetwork::Unspecified
        };
        let cause = Cause::RadioNetwork(cause);
        let refused = sessions
            .into_iter()
            .filter_map(|it| not_switched(it, cause));
        refuse(gnb, (id, ran_id), refused.collect(), ignored, ctx);
        ctx.emit(|| Event::PathNotSwitched { phone: id, gnb });
        // It left its old gNB, so nothing reaches it there.
        if self.phones.is_served(id) {
            self.release(id, cause, ctx);
        }
    }

    /// Whether the AMF can answer a gNB again that has the phone already: it still has one of the
    /// sessions with which the phone came, and does not send the phone on.
    fn can_confirm(&mut self, id: AmfUeNgapId, sessions: &[PduSessionId]) -> bool {
        let radio = self.phones.radio(id);
        let has_one = radio.is_some_and(|radio| sessions.iter().any(|it| radio.still_has(*it)));
        has_one && self.phones.handover(id).is_none()
    }

    fn switch_path(
        &mut self,
        id: AmfUeNgapId,
        supi: Supi,
        connection: Connection,
        mut request: PathSwitchRequest,
        ignored: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        // What waited for the end of a handover must not go to the old gNB. It waits on.
        self.stop_handover(id, NOT_NOW, ctx);
        // It can have moved on before the SMFs answered, and nobody waits for the answers any more.
        self.end_switch(id, ctx);
        self.drop_not_delivered(id, ctx);
        self.phones.keep_not_delivered(id);
        // What the old gNB asked for is outdated.
        self.phones.end_tunnel_move(id);
        let profile = self.phones.profile(id);
        let stored = profile.map(|profile| (&profile.capability).into());
        let has_wrong_capabilities = request.security_capabilities != stored;
        if has_wrong_capabilities {
            ctx.emit(|| Event::WrongCapabilities(id));
        }
        let old = self.phones.connection(id);
        let mut released = Vec::new();
        if old.is_some_and(|old| (old.gnb, old.ran_id) == (connection.gnb, connection.ran_id)) {
            // The gNB asks again. What has changed since the first time holds.
            // A session that was set up anew is left out, because its tunnel is newer than the
            // request can be.
            if let Some(radio) = self.phones.radio(id) {
                let is_gone = |item: &&SessionItem| !radio.is_set_up(item.session);
                let gone = request.sessions.iter().filter(is_gone);
                released.extend(gone.filter_map(|it| not_switched(it.session, UNSPECIFIED)));
                request.sessions.retain(|it| radio.still_has(it.session));
            }
        } else {
            self.move_connection((id, supi), connection, &mut request, ctx);
        }
        let mut switch = PathSwitch {
            timer: ctx.set_timer(SMF_TIMEOUT, Timer::Handover(id)),
            questions: Vec::new(),
            switched: Vec::new(),
            released,
            has_wrong_capabilities,
            ignored,
        };
        let mut unknown = Vec::new();
        for SessionItem { session, transfer } in request.sessions {
            match self.report_from_gnb(supi, session, FromGnb::PathSwitch(transfer), ctx) {
                Some(question) => switch.questions.push((question, session)),
                None => unknown.push(session),
            }
        }
        self.phones.begin_switch(id, switch);
        for session in unknown {
            self.not_switched(id, supi, session, None, ctx);
        }
        self.finish_switch(id, ctx);
    }

    /// The connection belongs to the new gNB, which does not have all sessions of the old one.
    fn move_connection(
        &mut self,
        (id, supi): (AmfUeNgapId, Supi),
        connection: Connection,
        request: &mut PathSwitchRequest,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let sessions: Vec<_> = request.sessions.iter().map(|item| item.session).collect();
        let mut left = self.phones.change_gnb(id, connection, &sessions, ctx.now());
        for SessionItem { session, transfer } in request.failed.take().into_iter().flatten() {
            if !sessions.contains(&session) {
                left.retain(|other| *other != session);
                self.report_from_gnb(supi, session, FromGnb::NoPathSwitch(transfer), ctx);
            }
        }
        for session in left {
            self.change_user_plane(supi, session, UserPlaneState::Deactivated, ctx);
        }
        if let Some(told) = self.phones.told_limit(id) {
            told.moved();
        }
    }

    /// Step 6: an SMF has answered.
    pub(crate) fn switch_answered(
        &mut self,
        id: AmfUeNgapId,
        supi: Supi,
        (question, session): (RequestId, PduSessionId),
        result: Result<Updated, UpdateError>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(switch) = self.phones.path_switch(id) else {
            return;
        };
        switch.questions.retain(|(other, _)| *other != question);
        let gnb = match result {
            Ok(Updated { gnb, .. }) | Err(UpdateError { gnb, .. }) => gnb,
        };
        match gnb {
            // It can have ended since.
            Some(ToGnb::PathSwitched(transfer)) if self.sessions.route(supi, session).is_some() => {
                switch.switched.push(SessionItem { session, transfer });
            }
            Some(ToGnb::PathNotSwitched(transfer)) => {
                self.not_switched(id, supi, session, Some(transfer), ctx);
            }
            _ => self.not_switched(id, supi, session, None, ctx),
        }
        self.finish_switch(id, ctx);
    }

    /// The new gNB releases a session. The phone keeps it, without a user plane.
    fn not_switched(
        &mut self,
        id: AmfUeNgapId,
        supi: Supi,
        session: PduSessionId,
        transfer: Option<Transfer>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        if let Some(radio) = self.phones.radio(id) {
            radio.lost(session);
        }
        self.change_user_plane(supi, session, UserPlaneState::Deactivated, ctx);
        if let Some(switch) = self.phones.path_switch(id) {
            let item = transfer.map(|transfer| SessionItem { session, transfer });
            let item = item.or_else(|| not_switched(session, UNSPECIFIED));
            switch.released.extend(item);
        }
    }

    /// Some SMFs did not answer in time.
    pub(crate) fn switch_expired(&mut self, id: AmfUeNgapId, ctx: &mut Ctx<'_, Self>) {
        let supi = self.phones.supi(id);
        let (Some(supi), Some(switch)) = (supi, self.phones.path_switch(id)) else {
            return;
        };
        for (_, session) in core::mem::take(&mut switch.questions) {
            self.not_switched(id, supi, session, None, ctx);
        }
        self.finish_switch(id, ctx);
    }

    /// Step 7, once all SMFs have answered.
    fn finish_switch(&mut self, id: AmfUeNgapId, ctx: &mut Ctx<'_, Self>) {
        let switch = self.phones.path_switch(id);
        if switch.is_none_or(|switch| !switch.questions.is_empty()) {
            return;
        }
        let connection = self.phones.connection(id);
        let (Some(connection), Some(switch)) = (connection, self.end_switch(id, ctx)) else {
            return;
        };
        let Connection {
            gnb,
            ran_id,
            tracking_area,
        } = connection;
        let PathSwitch {
            switched,
            mut released,
            ignored,
            ..
        } = switch;
        let profile = self.phones.profile(id);
        let allowed_slices = self.slices_for_next_gnb(id);
        if let (false, Some(profile), Some((security_context, has_new_key))) = (
            switched.is_empty(),
            profile,
            self.phones.key_for_next_gnb(id),
        ) {
            let capabilities = (&profile.capability).into();
            let answer = PathSwitchRequestAcknowledge {
                amf_ue_id: id,
                ran_ue_id: ran_id,
                security_capabilities: switch.has_wrong_capabilities.then_some(capabilities),
                security_context,
                has_new_key,
                switched: Some(switched),
                released: (!released.is_empty()).then_some(released),
                allowed_slices,
                diagnostics: ignored,
                assistance: self.assistance(self.phones.guti(id), tracking_area),
                reports: self.wanted_reports(),
            };
            send_ngap(gnb, &answer.into(), ctx);
            self.phones.key_is_in_use(id);
            ctx.emit(|| Event::PathSwitched { phone: id, gnb });
            self.resume_deliveries(id, ctx);
            if let Some(supi) = self.phones.supi(id) {
                self.report_new_place(id, supi, ctx);
                self.finish_activation(id, supi, ctx);
            }
            return;
        }
        // Without a session, a gNB cannot keep the phone, which comes back on another connection.
        // It is the same if the phone began to register from the start.
        for SessionItem { session, .. } in switched {
            released.extend(not_switched(session, UNSPECIFIED));
        }
        refuse(gnb, (id, ran_id), released, ignored, ctx);
        ctx.emit(|| Event::PathNotSwitched { phone: id, gnb });
        self.forget(id, ctx);
    }

    /// Stops to wait for the SMFs, for example because the connection ends.
    pub(crate) fn end_switch(
        &mut self,
        id: AmfUeNgapId,
        ctx: &mut Ctx<'_, Self>,
    ) -> Option<PathSwitch> {
        let switch = self.phones.end_switch(id)?;
        ctx.cancel_timer(switch.timer);
        Some(switch)
    }
}

/// What the new gNB is told about a session that it has to release.
fn not_switched(session: PduSessionId, cause: Cause) -> Option<SessionItem> {
    // Encoding never fails.
    let transfer = PathNotSwitchedTransfer { cause }.encode().ok()?;
    Some(SessionItem { session, transfer })
}

fn refuse(
    gnb: NodeId,
    (amf_ue_id, ran_ue_id): (AmfUeNgapId, RanUeNgapId),
    released: Vec<SessionItem>,
    diagnostics: Option<CriticalityDiagnostics>,
    ctx: &mut Ctx<'_, Amf>,
) {
    let failure = PathSwitchRequestFailure {
        amf_ue_id,
        ran_ue_id,
        released: Some(released),
        diagnostics,
    };
    send_ngap(gnb, &failure.into(), ctx);
}
