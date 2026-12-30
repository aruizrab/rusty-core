//! The gNB of a phone has the UPF send packets to another gNB that serves the phone too, or takes
//! them back (TS 23.502 §4.14.1, TS 38.413 §8.2.5). The phone stays where it is.

use alloc::vec::Vec;
use core::time::Duration;

use rusty_core_codec::{
    ngap::{
        AmfUeNgapId, Cause, CauseRadioNetwork, CriticalityDiagnostics, PathNotSwitchedTransfer,
        PduSessionResourceModifyConfirm, PduSessionResourceModifyIndication, SessionItem, Transfer,
    },
    sbi::{
        RequestId,
        nsmf::{FromGnb, ToGnb, UpdateError, Updated},
    },
};
use rusty_core_node::{Ctx, NodeId, TimerId};
use rusty_core_types::{PduSessionId, Supi};
use serde::{Deserialize, Serialize};

use crate::{Amf, Timer, n2::send_ngap};

/// How long the SMFs may take. Our choice: an SMF asks a UPF that does not answer again for about ten
/// seconds, and says then what became of the session. Nothing waits for this, and packets go on
/// meanwhile. So this only ends the wait for an SMF that is gone.
pub(crate) const SMF_TIMEOUT: Duration = Duration::from_secs(15);

/// Other tunnels that the gNB of a phone asked for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TunnelMove {
    timer: TimerId,
    /// What the SMFs have not answered yet.
    questions: Vec<(RequestId, PduSessionId)>,
    /// What the gNB is told about its sessions.
    moved: Vec<SessionItem>,
    failed: Vec<SessionItem>,
    /// What was not understood in its request, which the answer has to say (TS 38.413 §10.3.4.2).
    ignored: Option<CriticalityDiagnostics>,
}

impl TunnelMove {
    /// Whether it waits for this answer of an SMF.
    pub(crate) fn waits_for(&self, question: RequestId) -> bool {
        self.questions.iter().any(|(other, _)| *other == question)
    }

    /// The tunnel of a session stays as it was.
    fn stays(&mut self, session: PduSessionId, transfer: Option<Transfer>) {
        let cause = Cause::RadioNetwork(CauseRadioNetwork::Unspecified);
        // Encoding never fails.
        let transfer = transfer.or_else(|| PathNotSwitchedTransfer { cause }.encode().ok());
        let item = transfer.map(|transfer| SessionItem { session, transfer });
        self.failed.extend(item);
    }
}

impl Amf {
    /// Steps 1 and 2. The gNB asks again only if it lost the answer, or does not want it any more.
    pub(crate) fn tunnels_to_move(
        &mut self,
        from: NodeId,
        request: PduSessionResourceModifyIndication,
        ignored: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let id = request.amf_ue_id;
        if !self.identify(from, id, request.ran_ue_id, ctx) {
            return;
        }
        self.end_tunnel_move(id, ctx);
        let supi = self.phones.supi(id);
        let mut change = TunnelMove {
            timer: ctx.set_timer(SMF_TIMEOUT, Timer::Tunnels(id)),
            questions: Vec::new(),
            moved: Vec::new(),
            failed: Vec::new(),
            ignored,
        };
        for SessionItem { session, transfer } in request.sessions {
            let said = FromGnb::MoveTunnel(transfer);
            let question = supi.and_then(|supi| self.report_from_gnb(supi, session, said, ctx));
            match question {
                Some(question) => change.questions.push((question, session)),
                None => change.stays(session, None),
            }
        }
        self.phones.begin_tunnel_move(id, change);
        self.finish_tunnel_move(id, ctx);
    }

    /// Step 7: an SMF has answered.
    pub(crate) fn tunnel_moved(
        &mut self,
        id: AmfUeNgapId,
        supi: Supi,
        (question, session): (RequestId, PduSessionId),
        result: Result<Updated, UpdateError>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let is_open = self.sessions.route(supi, session).is_some();
        let Some(change) = self.phones.tunnel_move(id) else {
            return;
        };
        change.questions.retain(|(other, _)| *other != question);
        let gnb = match result {
            Ok(Updated { gnb, .. }) | Err(UpdateError { gnb, .. }) => gnb,
        };
        match gnb {
            // It can have ended since.
            Some(ToGnb::TunnelMoved(transfer)) if is_open => {
                change.moved.push(SessionItem { session, transfer });
            }
            Some(ToGnb::TunnelNotMoved(transfer)) => change.stays(session, Some(transfer)),
            _ => change.stays(session, None),
        }
        self.finish_tunnel_move(id, ctx);
    }

    /// Some SMFs did not answer in time.
    pub(crate) fn tunnel_move_expired(&mut self, id: AmfUeNgapId, ctx: &mut Ctx<'_, Self>) {
        if let Some(change) = self.phones.tunnel_move(id) {
            for (_, session) in core::mem::take(&mut change.questions) {
                change.stays(session, None);
            }
            self.finish_tunnel_move(id, ctx);
        }
    }

    /// Step 8, once all SMFs have answered.
    fn finish_tunnel_move(&mut self, id: AmfUeNgapId, ctx: &mut Ctx<'_, Self>) {
        let change = self.phones.tunnel_move(id);
        if change.is_none_or(|change| !change.questions.is_empty()) {
            return;
        }
        let connection = self.phones.connection(id);
        if let (Some(change), Some(connection)) = (self.end_tunnel_move(id, ctx), connection) {
            let answer = PduSessionResourceModifyConfirm {
                amf_ue_id: id,
                ran_ue_id: connection.ran_id,
                modified: (!change.moved.is_empty()).then_some(change.moved),
                failed: (!change.failed.is_empty()).then_some(change.failed),
                diagnostics: change.ignored,
            };
            send_ngap(connection.gnb, &answer.into(), ctx);
        }
    }

    /// Stops to wait for the SMFs, for example because the connection ends.
    pub(crate) fn end_tunnel_move(
        &mut self,
        id: AmfUeNgapId,
        ctx: &mut Ctx<'_, Self>,
    ) -> Option<TunnelMove> {
        let change = self.phones.end_tunnel_move(id)?;
        ctx.cancel_timer(change.timer);
        Some(change)
    }
}
