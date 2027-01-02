//! Sessions in user plane functions (TS 29.244 §6.3).

use alloc::{boxed::Box, vec::Vec};
use core::time::Duration;

use rusty_core_codec::pfcp::{
    self, Addresses, Body, Cause, DeletionResponseFlags, EncodeError, FSeid, FailedRuleId,
    ReportResponseFlags, ReportType, Seid, SessionDeletionRequest, SessionEstablishmentRequest,
    SessionModificationRequest, SessionReportRequest, SessionReportResponse,
    delivery::{self, Failure, ReplyTo},
};
use rusty_core_node::{Ctx, NodeId};
use serde::{Deserialize, Serialize};

use crate::{
    Association, Event, Loss, NewSession, NotSent, Operation, Purpose, Smf, Timer,
    data_sessions::Change, rules::PlaneChange,
};

/// How long to wait before the UPF is asked again to delete a session. Our choice: PFCP does
/// not say what to do about a refusal, and a reason such as congestion goes away again.
const DELETE_AGAIN_AFTER: Duration = Duration::from_secs(30);

/// How long the SMF waits for reports about a session that the UPF has deleted (TS 29.244
/// §5.2.2.3.1). Ours does not send them any longer.
const REPORTS_COME_FOR: Duration = delivery::GIVE_UP_AFTER;

/// A session that the SMF has in a UPF.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Session {
    pub(crate) upf: NodeId,
    state: State,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum State {
    /// The UPF was asked to create it.
    Establishing { then_delete: bool },
    /// It exists, under this name of the UPF.
    Ready(Seid),
    /// The UPF was asked to change it.
    Modifying {
        remote: Seid,
        /// More changes, for after its answer.
        then_change: Vec<PlaneChange>,
        then_delete: bool,
    },
    /// The UPF was asked to delete it. If it refused, it is asked again later.
    Deleting(Seid),
}

impl Session {
    /// What the UPF calls it.
    pub(crate) const fn remote(&self) -> Option<Seid> {
        match self.state {
            State::Establishing { .. } => None,
            State::Ready(remote) | State::Modifying { remote, .. } | State::Deleting(remote) => {
                Some(remote)
            }
        }
    }
}

impl Smf {
    /// Asks a UPF to create a session, and returns the identifier that events name it
    /// by. [`Event::SessionEstablished`], [`Event::SessionRefused`] or
    /// [`Event::SessionLost`] follows.
    ///
    /// # Errors
    ///
    /// If the request was not sent. Then there is no session, and no event follows.
    pub fn establish(
        &mut self,
        upf: NodeId,
        session: NewSession,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<Seid, NotSent> {
        if !self.is_associated(upf) {
            return Err(NotSent::NotAssociated);
        }
        let id = Seid(self.next_session);
        let NewSession {
            pdn_type,
            pdrs,
            fars,
            qers,
            urrs,
            is_watched,
        } = session;
        let request = SessionEstablishmentRequest {
            node: self.config.name.clone(),
            cp_seid: FSeid {
                seid: id,
                addresses: Addresses::V4(self.config.address),
            },
            pdrs,
            fars,
            urrs,
            qers,
            bar: None,
            pdn_type: Some(pdn_type),
            inactivity_timer: self.inactivity_timer().filter(|_| is_watched),
        };
        // The UPF has not chosen a name yet (TS 29.244 §7.2.2.4.2).
        let session = Some(Seid(0));
        self.delivery
            .request(upf, session, request, Purpose::Establish(id), ctx)
            .map_err(NotSent::Invalid)?;
        self.next_session += 1;
        let state = State::Establishing { then_delete: false };
        self.sessions.insert(id, Session { upf, state });
        Ok(id)
    }

    /// Asks the UPF to change a session. [`Event::SessionModified`],
    /// [`Event::SessionRefused`] or [`Event::SessionLost`] follows.
    ///
    /// # Errors
    ///
    /// If the request was not sent. Then the session stays as it is, and no event
    /// follows.
    pub fn modify(
        &mut self,
        id: Seid,
        changes: SessionModificationRequest,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<(), NotSent> {
        let session = self.sessions.get_mut(&id).ok_or(NotSent::UnknownSession)?;
        if !matches!(
            self.associations.get(&session.upf),
            Some(Association::Up { .. })
        ) {
            return Err(NotSent::NotAssociated);
        }
        let State::Ready(remote) = session.state else {
            return Err(NotSent::Busy);
        };
        let purpose = Purpose::Modify(id);
        self.delivery
            .request(session.upf, Some(remote), changes, purpose, ctx)
            .map_err(NotSent::Invalid)?;
        session.state = State::Modifying {
            remote,
            then_change: Vec::new(),
            then_delete: false,
        };
        Ok(())
    }

    /// Asks the UPF to do something in another way, as soon as it has answered what it was asked
    /// before. The outcome is reported once for all of these changes.
    ///
    /// # Errors
    ///
    /// Like [`Smf::modify`].
    pub(crate) fn change_plane(
        &mut self,
        id: Seid,
        change: PlaneChange,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<(), NotSent> {
        if let Some(session) = self.sessions.get_mut(&id)
            && let State::Modifying { then_change, .. } = &mut session.state
        {
            then_change.push(change);
            return Ok(());
        }
        self.modify(id, self.changes_for(change), ctx)
    }

    /// Whether the UPF still has to answer what it was asked about a session.
    pub(crate) fn is_changing_plane(&self, id: Seid) -> bool {
        let state = self.sessions.get(&id).map(|session| &session.state);
        matches!(state, Some(State::Modifying { .. }))
    }

    /// What to ask of the UPF. With a new tunnel or if asked to, it waits for the whole time again before
    /// it reports that nothing comes, even if it did so already.
    fn changes_for(&self, change: PlaneChange) -> SessionModificationRequest {
        let watches = matches!(change, PlaneChange::Towards(..) | PlaneChange::WatchAgain);
        let changes = SessionModificationRequest::from(change);
        SessionModificationRequest {
            inactivity_timer: self.inactivity_timer().filter(|_| watches),
            ..changes
        }
    }

    /// In seconds (TS 29.244 §8.2.83).
    fn inactivity_timer(&self) -> Option<u32> {
        let time = self.config.inactivity_timer?;
        let seconds = time.as_secs() + u64::from(time.subsec_nanos() > 0);
        Some(seconds.try_into().unwrap_or(u32::MAX))
    }

    /// Asks the UPF to change the rules of the tunnel between two gNBs. That does not wait for other
    /// changes, and they do not wait for it, because no other rules are touched. TS 29.244 §6.4 allows
    /// several requests at once. [`Smf::relay_answered`] follows, unless the session ends.
    pub(crate) fn change_relay(
        &mut self,
        id: Seid,
        changes: SessionModificationRequest,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<(), NotSent> {
        let session = self.sessions.get(&id).ok_or(NotSent::UnknownSession)?;
        if !self.is_associated(session.upf) {
            return Err(NotSent::NotAssociated);
        }
        let (State::Ready(remote) | State::Modifying { remote, .. }) = session.state else {
            return Err(NotSent::Busy);
        };
        let purpose = Purpose::ChangeRelay(id);
        self.delivery
            .request(session.upf, Some(remote), changes, purpose, ctx)
            .map_err(NotSent::Invalid)
    }

    /// Deletes a session, as soon as the UPF has answered what it was asked before.
    /// [`Event::SessionDeleted`] or [`Event::SessionLost`] follows, and nothing about what
    /// was under way.
    ///
    /// If the UPF refuses, which [`Event::SessionRefused`] reports, the SMF asks again later
    /// for as long as the association lasts. It does not give up the association, because
    /// that would end the sessions of all other phones too.
    ///
    /// # Errors
    ///
    /// If the SMF does not know the session, or is not able to ask the UPF. It does
    /// nothing if the session is being deleted already.
    pub fn delete(&mut self, id: Seid, ctx: &mut Ctx<'_, Self>) -> Result<(), NotSent> {
        let session = self.sessions.get_mut(&id).ok_or(NotSent::UnknownSession)?;
        if !matches!(
            self.associations.get(&session.upf),
            Some(Association::Up { .. })
        ) {
            return Err(NotSent::NotAssociated);
        }
        match &mut session.state {
            State::Establishing { then_delete } | State::Modifying { then_delete, .. } => {
                *then_delete = true;
                Ok(())
            }
            State::Deleting(_) => Ok(()),
            State::Ready(remote) => {
                let remote = *remote;
                self.send_deletion(id, remote, ctx)
                    .map_err(NotSent::Invalid)
            }
        }
    }

    fn send_deletion(
        &mut self,
        id: Seid,
        remote: Seid,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<(), EncodeError> {
        let Some(session) = self.sessions.get_mut(&id) else {
            return Ok(());
        };
        let request = SessionDeletionRequest {};
        let purpose = Purpose::Delete(id);
        self.delivery
            .request(session.upf, Some(remote), request, purpose, ctx)?;
        session.state = State::Deleting(remote);
        Ok(())
    }

    /// Asks the UPF again to delete a session.
    pub(crate) fn delete_again(&mut self, id: Seid, ctx: &mut Ctx<'_, Self>) {
        let Some(session) = self.sessions.get(&id) else {
            return;
        };
        // An association that is ending takes the session with it.
        if let State::Deleting(remote) = session.state
            && self.is_associated(session.upf)
            && let Err(error) = self.send_deletion(id, remote, ctx)
        {
            ctx.emit(|| Event::NotSent(error));
        }
    }

    pub(crate) fn establishment_answered(
        &mut self,
        upf: NodeId,
        id: Seid,
        result: Result<Body, Failure>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let response = match result {
            Ok(Body::SessionEstablishmentResponse(response)) => *response,
            other => return self.unusable(upf, &other, ctx),
        };
        let Some(session) = self.sessions.get_mut(&id) else {
            return;
        };
        let then_delete = session.state == State::Establishing { then_delete: true };
        match response.up_seid {
            Some(FSeid { seid: remote, .. }) if response.cause.is_accepted() => {
                session.state = State::Ready(remote);
                let created = response.created_pdrs;
                if !self.delete_now(id, remote, then_delete, ctx) {
                    ctx.emit(|| Event::SessionEstablished {
                        session: id,
                        created: created.clone(),
                    });
                    self.user_plane_changed(id, &Change::Created(created), ctx);
                }
            }
            _ if then_delete => self.deleted(id, ctx),
            // It ends with the association below, and can be asked for again after that.
            _ if response.cause == Cause::NoEstablishedPfcpAssociation => {}
            _ => {
                self.sessions.remove(&id);
                let operation = Operation::Establish;
                self.refused(id, operation, response.cause, response.failed_rule, ctx);
            }
        }
        self.check_association(upf, response.cause, ctx);
    }

    pub(crate) fn modification_answered(
        &mut self,
        upf: NodeId,
        id: Seid,
        result: Result<Body, Failure>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let response = match result {
            Ok(Body::SessionModificationResponse(response)) => *response,
            other => return self.unusable(upf, &other, ctx),
        };
        if response.cause == Cause::NoEstablishedPfcpAssociation {
            // All its sessions end with the association.
            return self.check_association(upf, response.cause, ctx);
        }
        let Some(session) = self.sessions.get_mut(&id) else {
            return;
        };
        let State::Modifying {
            remote,
            then_change,
            then_delete,
        } = &mut session.state
        else {
            return;
        };
        let (remote, then_delete) = (*remote, *then_delete);
        let then_change = core::mem::take(then_change);
        if response.cause == Cause::SessionContextNotFound {
            return self.lost(id, ctx);
        }
        session.state = State::Ready(remote);
        let usage = response.usage.iter();
        self.counted(id, usage.map(|usage| (usage.id, usage.volume)), ctx);
        if !self.delete_now(id, remote, then_delete, ctx) {
            if response.cause.is_accepted() {
                ctx.emit(|| Event::SessionModified {
                    session: id,
                    created: response.created_pdrs.clone(),
                });
                self.change_next(id, then_change, ctx);
            } else {
                let operation = Operation::Modify;
                self.refused(id, operation, response.cause, response.failed_rule, ctx);
            }
        }
        self.check_association(upf, response.cause, ctx);
    }

    /// Goes on with the changes that waited for the answer of the UPF.
    fn change_next(&mut self, id: Seid, changes: Vec<PlaneChange>, ctx: &mut Ctx<'_, Self>) {
        if changes.is_empty() {
            return self.user_plane_changed(id, &Change::Modified, ctx);
        }
        for change in changes {
            // Only the loss of the association prevents it, and that ends the session.
            if let Err(NotSent::Invalid(error)) = self.change_plane(id, change, ctx) {
                ctx.emit(|| Event::NotSent(error));
            }
        }
    }

    pub(crate) fn relay_changed(
        &mut self,
        upf: NodeId,
        id: Seid,
        result: Result<Body, Failure>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let response = match result {
            Ok(Body::SessionModificationResponse(response)) => *response,
            other => return self.unusable(upf, &other, ctx),
        };
        let cause = response.cause;
        // If it is being deleted, nobody needs the tunnel any more.
        let state = self.sessions.get(&id).map(|session| &session.state);
        if let Some(State::Ready(_) | State::Modifying { .. }) = state {
            if cause == Cause::SessionContextNotFound {
                return self.lost(id, ctx);
            }
            if cause.is_accepted() {
                let created = response.created_pdrs;
                ctx.emit(|| Event::SessionModified {
                    session: id,
                    created: created.clone(),
                });
                self.relay_answered(id, Some(&created), ctx);
            } else {
                ctx.emit(|| Event::SessionRefused {
                    session: id,
                    operation: Operation::Modify,
                    cause,
                    rule: response.failed_rule,
                });
                self.relay_answered(id, None, ctx);
            }
        }
        self.check_association(upf, cause, ctx);
    }

    /// The UPF does not know the session any more.
    fn lost(&mut self, id: Seid, ctx: &mut Ctx<'_, Self>) {
        let session = self.sessions.remove(&id);
        let is_deleted = session.is_some_and(
            |session| matches!(session.state, State::Modifying { then_delete, .. } if then_delete),
        );
        ctx.emit(|| {
            if is_deleted {
                Event::SessionDeleted(id)
            } else {
                Event::SessionLost(id)
            }
        });
        self.user_plane_changed(id, &Change::Gone, ctx);
    }

    pub(crate) fn deletion_answered(
        &mut self,
        upf: NodeId,
        id: Seid,
        result: Result<Body, Failure>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let (cause, usage, flags) = match result {
            Ok(Body::SessionDeletionResponse(response)) => {
                (response.cause, response.usage, response.flags)
            }
            other => return self.unusable(upf, &other, ctx),
        };
        let Some(session) = self.sessions.get_mut(&id) else {
            return;
        };
        let State::Deleting(_) = session.state else {
            return;
        };
        // One that the UPF does not have is gone too.
        if cause.is_accepted() || cause == Cause::SessionContextNotFound {
            self.counted(id, usage.iter().map(|usage| (usage.id, usage.volume)), ctx);
            // There is only one rule.
            let last = usage.last().map(|usage| usage.sequence);
            if flags.contains(DeletionResponseFlags::PURU) && self.has_to_wait_for_reports(id, last)
            {
                ctx.set_timer(REPORTS_COME_FOR, Timer::LastReports(id));
            } else {
                self.deleted(id, ctx);
            }
        } else {
            // Nobody cancels it: if the session is gone by then, it does nothing.
            ctx.set_timer(DELETE_AGAIN_AFTER, Timer::DeleteAgain(id));
            self.refused(id, Operation::Delete, cause, None, ctx);
        }
        self.check_association(upf, cause, ctx);
    }

    /// No more reports come about a session that the UPF has deleted.
    pub(crate) fn last_reports_came(&mut self, id: Seid, ctx: &mut Ctx<'_, Self>) {
        // It is gone already without the association, or if they came earlier.
        if self.sessions.contains_key(&id) {
            self.deleted(id, ctx);
        }
    }

    /// Deletes a session if somebody asked for that while the UPF was busy with it.
    fn delete_now(
        &mut self,
        id: Seid,
        remote: Seid,
        then_delete: bool,
        ctx: &mut Ctx<'_, Self>,
    ) -> bool {
        if then_delete && let Err(error) = self.send_deletion(id, remote, ctx) {
            ctx.emit(|| Event::NotSent(error));
        }
        then_delete
    }

    fn deleted(&mut self, id: Seid, ctx: &mut Ctx<'_, Self>) {
        self.sessions.remove(&id);
        ctx.emit(|| Event::SessionDeleted(id));
        self.user_plane_changed(id, &Change::Gone, ctx);
    }

    /// A UPF answers something that the SMF gave up, or asked in its former life, or got an answer to
    /// already. If that created a session, nobody else would ever delete it. A second one for a session
    /// that works would even take the packets for its phone.
    pub(crate) fn answered_late(
        &mut self,
        upf: NodeId,
        response: pfcp::Message,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let is_asked = matches!(
            self.associations.get(&upf),
            Some(Association::Requested { .. } | Association::Up { .. })
        );
        let created = match response.body {
            Body::SessionEstablishmentResponse(created) if created.cause.is_accepted() => created,
            _ => return ctx.emit(|| Event::Ignored),
        };
        let Some(FSeid { seid: remote, .. }) = created.up_seid else {
            return ctx.emit(|| Event::Ignored);
        };
        let known = response.header.session.map(|id| self.sessions.get(&id));
        let is_copy = match known {
            // The UPF says who answers, but not about what.
            None => true,
            // The UPF gives each session a name of its own.
            Some(Some(session)) => session.remote().is_none_or(|known| known == remote),
            Some(None) => false,
        };
        // If the UPF has not been asked for an association since, that deletes everything.
        if is_copy || !is_asked {
            return ctx.emit(|| Event::Ignored);
        }
        let (request, purpose) = (SessionDeletionRequest {}, Purpose::DeleteUnknown);
        let result = self
            .delivery
            .request(upf, Some(remote), request, purpose, ctx);
        if let Err(error) = result {
            ctx.emit(|| Event::NotSent(error));
        }
    }

    pub(crate) fn unknown_deleted(
        &mut self,
        upf: NodeId,
        result: &Result<Body, Failure>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        match result {
            Ok(Body::SessionDeletionResponse(response)) if self.is_associated(upf) => {
                self.check_association(upf, response.cause, ctx);
            }
            Ok(_) => {}
            Err(_) => self.unusable(upf, result, ctx),
        }
    }

    /// Nobody knows whether the UPF did what it was asked for. Starting anew is the only
    /// way to be sure of what it has.
    fn unusable(&mut self, upf: NodeId, result: &Result<Body, Failure>, ctx: &mut Ctx<'_, Self>) {
        // The delivery only passes on a response of the right kind.
        if let Err(reason) = result {
            self.lose(upf, Loss::Failed(*reason), ctx);
        }
    }

    /// A UPF without the association does not have its sessions either.
    fn check_association(&mut self, upf: NodeId, cause: Cause, ctx: &mut Ctx<'_, Self>) {
        if cause == Cause::NoEstablishedPfcpAssociation {
            self.lose(upf, Loss::Forgotten, ctx);
        }
    }

    /// Passes a report on (TS 29.244 §6.3.5.3).
    pub(crate) fn session_reported(
        &mut self,
        upf: NodeId,
        id: Seid,
        report: Box<SessionReportRequest>,
        reply: ReplyTo,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let mut cause = self.cause_for(upf, ctx);
        let session = self.sessions.get(&id).filter(|session| session.upf == upf);
        if cause.is_accepted() && session.is_none() {
            cause = Cause::SessionContextNotFound;
            ctx.emit(|| Event::Refused(cause));
        }
        let remote = session.and_then(Session::remote);
        let response = SessionReportResponse {
            cause,
            offending_element: None,
            update_bar: None,
            flags: ReportResponseFlags::default(),
        };
        // 0 if the name is not known (TS 29.244 §7.2.2.4.2).
        self.answer(reply, Some(remote.unwrap_or_default()), response, ctx);
        if cause.is_accepted() {
            let has_data = report.kind.contains(ReportType::DLDR);
            let is_quiet = report.kind.contains(ReportType::UPIR);
            let usage: Vec<_> = report.usage.iter().map(|it| (it.id, it.volume)).collect();
            ctx.emit(|| Event::SessionReport {
                session: id,
                report,
            });
            if has_data {
                self.downlink_data_waits(id, ctx);
            }
            if is_quiet {
                self.nothing_was_sent(id, ctx);
            }
            self.counted(id, usage.into_iter(), ctx);
            if self.has_all_reports(id) {
                self.deleted(id, ctx);
            }
        }
    }

    fn refused(
        &mut self,
        session: Seid,
        operation: Operation,
        cause: Cause,
        rule: Option<FailedRuleId>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        ctx.emit(|| Event::SessionRefused {
            session,
            operation,
            cause,
            rule,
        });
        self.user_plane_changed(session, &Change::Refused(operation, cause), ctx);
    }
}
