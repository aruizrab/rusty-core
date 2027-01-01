//! What phones and gNBs say about their sessions (TS 29.502 §5.2.2.3).

use rusty_core_codec::{
    nas::{
        NasContainer, Side,
        sm::{self, ReleaseReject, SmCause, Status, Transaction},
    },
    ngap::{SetupFailureTransfer, SetupResponseTransfer},
    sbi::{
        Request, RequestId,
        nsmf::{
            self, FromGnb, HandoverState, SmContextRef, ToGnb, UpdateSmContext, Updated,
            UserPlaneState,
        },
    },
};
use rusty_core_node::{Ctx, NodeId};

use super::{
    Asker, NotUpdated, Stage, answer_other_session, answer_unreadable, handover::not_switched,
    update_error,
};
use crate::Smf;

impl Smf {
    pub(super) fn sm_update_requested(
        &mut self,
        amf: NodeId,
        request: Request<UpdateSmContext>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let update = Asker {
            node: amf,
            request: request.id,
            after: request.operation.after,
        };
        let UpdateSmContext {
            context,
            nas,
            gnb,
            user_plane,
            handover,
            location,
            release,
            after: _,
        } = request.operation;
        if !self.is_known_to(amf, context) {
            let error = nsmf::Error::ContextNotFound;
            return self.answer_update(update, Err(update_error(error)), ctx);
        }
        if self.is_overtaken(context, request.id, user_plane, handover, gnb.as_ref()) {
            let error = nsmf::Error::TimedOutRequest;
            let refusal = match gnb {
                Some(FromGnb::PathSwitch(_)) => not_switched(ToGnb::PathNotSwitched, error),
                Some(FromGnb::MoveTunnel(_)) => not_switched(ToGnb::TunnelNotMoved, error),
                _ => update_error(error),
            };
            return self.answer_update(update, Err(refusal), ctx);
        }
        if release.is_some() {
            return self.release_for_amf(context, update, ctx);
        }
        match user_plane {
            Some(UserPlaneState::Deactivated) => return self.suspend(context, update, ctx),
            Some(UserPlaneState::Activating) => return self.activate(context, update, ctx),
            None => {}
        }
        if let Some(state) = handover {
            return self.hand_over(context, update, state, (nas.as_ref(), gnb.as_ref()), ctx);
        }
        match (nas, gnb) {
            (None, None) => {
                if location.is_some() {
                    self.phone_moved(context, ctx);
                }
                self.answer_update(update, Ok(Updated::default()), ctx);
            }
            (Some(nas), None) => self.phone_said(context, update, &nas, ctx),
            (None, Some(FromGnb::SetUp(transfer))) => {
                let response = SetupResponseTransfer::decode(&transfer.0).ok();
                self.set_up(context, update, response.as_ref(), ctx);
            }
            (None, Some(FromGnb::NotSetUp(transfer))) => {
                let failure = SetupFailureTransfer::decode(&transfer.0).ok();
                self.not_set_up(context, update, failure.map(|failure| failure.cause), ctx);
            }
            (None, Some(FromGnb::Modified(transfer))) => {
                self.gnb_modified(context, update, &transfer, ctx);
            }
            (None, Some(FromGnb::NotModified(transfer))) => {
                self.gnb_not_modified(context, update, &transfer, ctx);
            }
            (None, Some(FromGnb::Notified(transfer))) => {
                self.flows_let_go(context, update, &transfer, ctx);
            }
            // What this says more than its kind changes nothing.
            (None, Some(FromGnb::Released(_))) => self.gnb_let_go(context, update, ctx),
            (None, Some(FromGnb::PathSwitch(transfer))) => {
                self.switch_path(context, update, &transfer, ctx);
            }
            (None, Some(FromGnb::MoveTunnel(transfer))) => {
                self.move_tunnel(context, update, &transfer, ctx);
            }
            // TS 29.502 §5.2.2.3.3. The gNB can set it up again when there is something to send.
            // If the gNB let it go because the UPF lost it, the SMF finds that out here.
            (None, Some(FromGnb::NoPathSwitch(transfer) | FromGnb::LetGo(transfer))) => {
                self.let_go(context, update, &transfer, ctx);
            }
            // These come with the state of the handover.
            (
                None,
                Some(
                    FromGnb::HandoverRequired(_)
                    | FromGnb::HandoverAccepted(_)
                    | FromGnb::HandoverRefused(_),
                ),
            )
            // They come in separate messages of the gNB, so the AMF does not join them.
            | (Some(_), Some(_)) => {
                let error = nsmf::Error::SystemFailure;
                self.answer_update(update, Err(update_error(error)), ctx);
            }
        }
    }

    /// Whether the AMF has said something newer about where the packets of a session go. This would
    /// undo that, and the AMF does not expect it any more (TS 29.500 §6.11.2). Otherwise this is the
    /// newest.
    ///
    /// The rest does not need this. What ends the session holds, whenever it arrives, and what
    /// answers a change names the message with which this SMF asked for it.
    fn is_overtaken(
        &mut self,
        id: SmContextRef,
        request: RequestId,
        user_plane: Option<UserPlaneState>,
        handover: Option<HandoverState>,
        gnb: Option<&FromGnb>,
    ) -> bool {
        let Some(session) = self.data_sessions.contexts.get_mut(&id) else {
            return false;
        };
        let says_where = user_plane.is_some()
            || handover.is_some()
            || matches!(
                gnb,
                Some(
                    FromGnb::SetUp(_)
                        | FromGnb::NotSetUp(_)
                        | FromGnb::PathSwitch(_)
                        | FromGnb::MoveTunnel(_)
                        | FromGnb::NoPathSwitch(_)
                        | FromGnb::LetGo(_)
                )
            );
        if !says_where {
            return false;
        }
        if session.newest > request {
            return true;
        }
        // Without a session that can move, a handover does nothing, so what the gNB says still counts.
        if handover.is_none() || session.stage.can_move() {
            session.newest = request;
        }
        false
    }

    fn phone_said(
        &mut self,
        id: SmContextRef,
        update: Asker,
        nas: &NasContainer,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(session) = self.data_sessions.contexts.get(&id) else {
            return;
        };
        let unreadable = |nas| {
            let error = nsmf::Error::N1SmError;
            Err(NotUpdated {
                nas,
                ..update_error(error)
            })
        };
        let message = match sm::Message::decode(&nas.0) {
            Ok(message) if message.session == Some(session.session) => message,
            Ok(message) => {
                let nas = answer_other_session(&message);
                return self.answer_update(update, unreadable(nas), ctx);
            }
            Err(error) => {
                let nas = answer_unreadable(error, |procedure, of| {
                    self.is_under_way((id, update), procedure, of)
                });
                return self.answer_update(update, unreadable(nas), ctx);
            }
        };
        let transaction = message.transaction;
        let cause = match message.body {
            sm::Body::ReleaseRequest(_) => match (transaction, &session.stage) {
                (Some(_), stage) if stage.is_offered() => {
                    return self.release_requested(id, update, transaction, ctx);
                }
                // The phone gets its answer from the release that is under way
                // (TS 24.501 §6.3.3.5 c).
                (Some(_), Stage::Releasing(_)) => {
                    return self.answer_update(update, Ok(Updated::default()), ctx);
                }
                // The phone does not have the session yet (TS 24.501 §6.4.3.6 a).
                (Some(_), _) => {
                    let cause = SmCause::InvalidSessionIdentity;
                    let nas = session.message(transaction, ReleaseReject { cause });
                    return self.answer_update(update, Ok(Updated { nas, gnb: None }), ctx);
                }
                // TS 24.501 §7.3.1 c.
                (None, _) => SmCause::InvalidPtiValue,
            },
            sm::Body::ReleaseComplete(_) => {
                if self.is_releasing(id, transaction) {
                    return self.phone_released(id, update, ctx);
                }
                // TS 24.501 §7.3.1 a.
                SmCause::PtiMismatch
            }
            // It answers a command that the SMF has given up since. All of them have the same transaction, none, so
            // the phone answers them in order, and there is no mismatch (TS 24.501 §7.3.1 a).
            sm::Body::ModificationComplete(_) | sm::Body::ModificationCommandReject(_)
                if transaction.is_none() && self.awaits_outdated(id) =>
            {
                return self.phone_answered_outdated(id, update, ctx);
            }
            // TS 24.501 §7.3.1 a, also for one that comes too late.
            sm::Body::ModificationComplete(_) | sm::Body::ModificationCommandReject(_)
                if !self.is_under_way((id, update), sm::Procedure::Modification, transaction) =>
            {
                SmCause::PtiMismatch
            }
            sm::Body::ModificationComplete(_) => return self.phone_modified(id, update, ctx),
            sm::Body::ModificationCommandReject(reject) => {
                return self.phone_not_modified(id, update, reject.cause, ctx);
            }
            sm::Body::Status(Status { cause }) => {
                return self.phone_reported(id, update, transaction, cause, ctx);
            }
            // TS 24.501 §7.3.1 c.
            sm::Body::EstablishmentRequest(_) if transaction.is_none() => SmCause::InvalidPtiValue,
            // TS 24.501 §7.4.
            body if !body.is_for(Side::Network) => SmCause::MessageTypeNotImplemented,
            _ => SmCause::MessageTypeNotCompatible,
        };
        let nas = session.message(transaction, Status { cause });
        self.answer_update(update, Ok(Updated { nas, gnb: None }), ctx);
    }

    /// Whether the phone can end this procedure with an answer in this transaction.
    fn is_under_way(
        &self,
        (id, update): (SmContextRef, Asker),
        procedure: sm::Procedure,
        transaction: Option<Transaction>,
    ) -> bool {
        match procedure {
            sm::Procedure::Release => self.is_releasing(id, transaction),
            sm::Procedure::Modification => transaction.is_none() && self.is_changing(id, update),
            sm::Procedure::Establishment => true,
        }
    }

    /// The phone found an error in what it got (TS 24.501 §6.5.3).
    fn phone_reported(
        &mut self,
        id: SmContextRef,
        update: Asker,
        transaction: Option<Transaction>,
        cause: SmCause,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(session) = self.data_sessions.contexts.get(&id) else {
            return;
        };
        let ends_procedure = matches!(
            cause,
            SmCause::PtiMismatch
                | SmCause::InvalidPtiValue
                | SmCause::InvalidMandatoryInformation
                | SmCause::MessageTypeNotImplemented
        );
        let has_no_session = cause == SmCause::InvalidSessionIdentity;
        match session.stage {
            // The phone did not accept the session, or does not know it.
            ref stage
                if stage.is_offered()
                    && (has_no_session
                        || ends_procedure && transaction == Some(session.transaction)) =>
            {
                self.release_at_gnb(id, update, ctx);
            }
            Stage::Releasing(_)
                if has_no_session || ends_procedure && self.is_releasing(id, transaction) =>
            {
                self.phone_released(id, update, ctx);
            }
            // It did not understand that the session changes.
            Stage::Active
                if ends_procedure
                    && self.is_under_way(
                        (id, update),
                        sm::Procedure::Modification,
                        transaction,
                    ) =>
            {
                self.phone_not_modified(id, update, cause, ctx);
            }
            _ => self.answer_update(update, Ok(Updated::default()), ctx),
        }
    }
}
