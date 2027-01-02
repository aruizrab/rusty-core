//! What phones and gNBs say about sessions, on the way to the SMF.

use alloc::vec::Vec;

use rusty_core_codec::{
    nas::{GmmCause, NasContainer, RequestType, UlNasTransport},
    ngap::{
        AmfUeNgapId, Cause, CauseNas, CauseRadioNetwork, PduSessionResourceModifyResponse,
        PduSessionResourceReleaseCommand, PduSessionResourceReleaseResponse,
        PduSessionResourceSetupResponse, ReleaseCommandTransfer, SessionItem, SetupFailureTransfer,
        Transfer,
    },
    sbi::{
        Request, RequestId,
        nsmf::{
            self, CreateSmContext, FromGnb, HandoverState, ReleaseCause, ReleaseSmContext,
            UpdateSmContext, UserPlaneState,
        },
    },
};
use rusty_core_node::{Ctx, NodeId};
use rusty_core_types::{GnbId, PduSessionId, Supi};

use super::{
    Delivery,
    contexts::{Owner, Route, State, Topic},
    radio::{Client, Task},
};
use crate::{Amf, Event, SmfChoice, handover::NOT_NOW, n2::send_ngap, phones::Registration};

/// The AMF could not pass a message of a phone on. TS 24.501 §5.4.5.3.2 e) has #91 for
/// the case that the subscription or the slice does not have the data network, but here
/// only the SMF knows that.
pub(super) const NOT_FORWARDED: Reason = (GmmCause::PayloadWasNotForwarded, None);

/// Why, and how many seconds the phone has to wait before it asks again.
pub(super) type Reason = (GmmCause, Option<u64>);

impl Amf {
    /// Passes a message of a registered phone to the SMF that serves the session, or
    /// chooses one for a new session (TS 24.501 §5.4.5.2.3 and §5.4.5.2.5).
    pub(crate) fn receive_transport(
        &mut self,
        id: AmfUeNgapId,
        registration: &Registration,
        transport: UlNasTransport,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(supi) = self.phones.supi(id) else {
            return;
        };
        let UlNasTransport {
            session,
            payload,
            request,
            slice,
            dnn,
        } = transport;
        let is_allowed = slice.is_none_or(|slice| registration.allowed_slices.contains(&slice));
        let route = self.sessions.route(supi, session);
        let owner = route.and_then(|route| route.owner());
        match (request, owner) {
            (Some(RequestType::Initial), _) => {
                // The phone has no older session with this number any more, also if it does
                // not get the new one (TS 24.501 §5.4.5.2.5 a) 12).
                self.give_up_session(id, supi, session, ctx);
                let slice = slice.unwrap_or(registration.default_slice);
                // The phone may not know yet that the slice went away.
                let is_there = is_allowed && !self.is_slice_away(id, slice);
                let choice = self.config.smfs.get(&slice).filter(|_| is_there);
                let Some(choice) = choice.cloned() else {
                    return self.send_back(id, supi, session, payload, NOT_FORWARDED, ctx);
                };
                let SmfChoice {
                    smf,
                    default_dnn,
                    needs_gnb,
                } = choice;
                if let Some(wait) = self.holds_session_back(id, smf, ctx) {
                    let congested = (GmmCause::Congestion, Some(wait));
                    return self.send_back(id, supi, session, payload, congested, ctx);
                }
                let operation = CreateSmContext {
                    supi,
                    guami: self.config.guami,
                    session,
                    slice,
                    dnn: dnn.unwrap_or(default_dnn),
                    nas: payload,
                    gnb: self.gnb_of(id).filter(|_| needs_gnb),
                    has_priority: self.phones.has_priority(id),
                    recovery_time: self.recovery_time,
                };
                let topic = Topic::Creation(supi, session);
                let question = self.ask_smf(smf, topic, ctx, |id| {
                    nsmf::Message::CreateSmContext(Request { id, operation })
                });
                let state = State::Asked(question);
                let route = Route {
                    smf,
                    slice,
                    state,
                    last_transfer: None,
                };
                self.sessions.insert(supi, session, route);
            }
            (None, Some(owner)) => {
                self.phone_said(id, owner, (supi, session), payload, ctx);
            }
            (Some(RequestType::Modification), Some(owner)) if is_allowed => {
                self.phone_said(id, owner, (supi, session), payload, ctx);
            }
            // The slice is not allowed, no SMF has the session (yet), or it is something
            // that is not implemented: a session that comes from another access or from 4G,
            // one over several accesses, or an emergency.
            _ => self.send_back(id, supi, session, payload, NOT_FORWARDED, ctx),
        }
    }

    /// The gNB that a phone is connected to.
    fn gnb_of(&self, id: AmfUeNgapId) -> Option<GnbId> {
        let connection = self.phones.connection(id)?;
        self.gnb(connection.gnb).map(|gnb| gnb.id)
    }

    /// Returns a message to the phone that no SMF got (TS 24.501 §5.4.5.3.1 e and f).
    pub(super) fn send_back(
        &mut self,
        id: AmfUeNgapId,
        supi: Supi,
        session: PduSessionId,
        nas: NasContainer,
        (cause, back_off): Reason,
        ctx: &mut Ctx<'_, Self>,
    ) {
        ctx.emit(|| Event::NotForwarded { phone: id, session });
        let delivery = Delivery {
            nas: Some(nas),
            cause: Some(cause),
            back_off,
            ..Delivery::new(supi, session)
        };
        self.deliver(delivery, ctx);
    }

    /// Handles what the gNB did about new sessions (TS 38.413 §8.2.1.2).
    pub(crate) fn sessions_set_up(
        &mut self,
        id: AmfUeNgapId,
        response: PduSessionResourceSetupResponse,
        ctx: &mut Ctx<'_, Self>,
    ) {
        for SessionItem { session, transfer } in response.set_up.into_iter().flatten() {
            self.gnb_answered(id, session, FromGnb::SetUp(transfer), ctx);
        }
        for SessionItem { session, transfer } in response.failed.into_iter().flatten() {
            self.gnb_answered(id, session, FromGnb::NotSetUp(transfer), ctx);
        }
    }

    /// The same for sessions that it had to change (TS 38.413 §8.2.3.2).
    pub(crate) fn sessions_modified(
        &mut self,
        id: AmfUeNgapId,
        response: PduSessionResourceModifyResponse,
        ctx: &mut Ctx<'_, Self>,
    ) {
        for SessionItem { session, transfer } in response.modified.into_iter().flatten() {
            self.gnb_answered(id, session, FromGnb::Modified(transfer), ctx);
        }
        for SessionItem { session, transfer } in response.failed.into_iter().flatten() {
            self.gnb_answered(id, session, FromGnb::NotModified(transfer), ctx);
        }
    }

    /// The same for sessions that it had to release (TS 38.413 §8.2.2.2).
    pub(crate) fn sessions_released(
        &mut self,
        id: AmfUeNgapId,
        response: PduSessionResourceReleaseResponse,
        ctx: &mut Ctx<'_, Self>,
    ) {
        for SessionItem { session, transfer } in response.released.into_iter().flatten() {
            self.gnb_answered(id, session, FromGnb::Released(transfer), ctx);
        }
    }

    /// The gNB let sessions go by itself (TS 38.413 §8.2.4.2). The SMFs decide what becomes of them.
    pub(crate) fn sessions_let_go(
        &mut self,
        id: AmfUeNgapId,
        released: Vec<SessionItem>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(supi) = self.phones.supi(id) else {
            return;
        };
        let is_news = self
            .phones
            .radio(id)
            .is_some_and(|radio| (released.iter()).any(|item| radio.can_let_go(item.session)));
        if is_news && self.phones.handover(id).is_some() {
            // What was prepared at the other gNB would have the session.
            self.cancel_handover(id, NOT_NOW, ctx);
        }
        for SessionItem { session, transfer } in released {
            let is_news = self
                .phones
                .radio(id)
                .is_some_and(|radio| radio.let_go(session));
            if is_news {
                self.report_from_gnb(supi, session, FromGnb::LetGo(transfer), ctx);
            } else {
                ctx.emit(|| Event::Ignored);
            }
        }
    }

    /// Something became of flows without a request. The SMFs decide what they do then (TS 38.413
    /// §8.2.4.2). What the gNB says about a session that it has to release makes no difference.
    pub(crate) fn flows_changed(
        &mut self,
        id: AmfUeNgapId,
        notified: Vec<SessionItem>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        for SessionItem { session, transfer } in notified {
            let radio = self.phones.radio(id);
            let is_news = radio.is_some_and(|radio| radio.can_let_go(session));
            match self.phones.supi(id).filter(|_| is_news) {
                Some(supi) => {
                    self.report_from_gnb(supi, session, FromGnb::Notified(transfer), ctx);
                }
                None => ctx.emit(|| Event::Ignored),
            }
        }
    }

    /// Passes on what the gNB said, unless the session is gone since.
    fn gnb_answered(
        &mut self,
        id: AmfUeNgapId,
        session: PduSessionId,
        answer: FromGnb,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let (task, is_there) = match &answer {
            FromGnb::SetUp(_) => (Task::SetUp, true),
            FromGnb::NotSetUp(transfer) => (Task::SetUp, has_it_already(transfer)),
            FromGnb::Modified(_) | FromGnb::NotModified(_) => (Task::Modify, true),
            FromGnb::Released(_) => (Task::Release, true),
            // They do not answer a task.
            FromGnb::HandoverRequired(_)
            | FromGnb::HandoverAccepted(_)
            | FromGnb::HandoverRefused(_)
            | FromGnb::PathSwitch(_)
            | FromGnb::NoPathSwitch(_)
            | FromGnb::Notified(_)
            | FromGnb::LetGo(_)
            | FromGnb::MoveTunnel(_) => return,
        };
        let radio = self.phones.radio(id);
        let client = radio.and_then(|radio| radio.answered(session, task, is_there));
        if task == Task::Release && client.is_some() {
            let next = self.phones.radio(id);
            if let Some(next) = next.and_then(|radio| radio.take_next(session)) {
                self.deliver(next, ctx);
            }
        }
        match (client, self.phones.supi(id)) {
            (Some((Client::Smf(owner), after)), Some(supi)) => {
                if self.sessions.is_current(supi, session, owner) {
                    if task == Task::SetUp {
                        self.set_up_settled(id, session);
                        let connection = self.phones.connection(id);
                        let gnb = connection.map(|it| it.gnb).filter(|_| !is_there);
                        self.sessions.was_set_up(supi, session, gnb);
                    }
                    self.gnb_said(owner, (supi, session), answer, after, ctx);
                }
            }
            // The AMF had the session released on its own, or set up again since.
            (Some((Client::Amf, _)), _) => {}
            _ => ctx.emit(|| Event::Ignored),
        }
    }

    /// Passes a message of a phone on.
    fn phone_said(
        &mut self,
        id: AmfUeNgapId,
        owner: Owner,
        (supi, session): (Supi, PduSessionId),
        nas: NasContainer,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let radio = self.phones.radio(id);
        let operation = UpdateSmContext {
            context: owner.context,
            nas: Some(nas),
            gnb: None,
            user_plane: None,
            handover: None,
            location: None,
            release: None,
            after: radio.and_then(|radio| radio.last_for_phone(session, owner.smf)),
        };
        self.send_update(owner.smf, supi, session, operation, ctx);
    }

    /// Passes on what a gNB said, and which message of the SMF it answers.
    fn gnb_said(
        &mut self,
        owner: Owner,
        (supi, session): (Supi, PduSessionId),
        gnb: FromGnb,
        after: Option<RequestId>,
        ctx: &mut Ctx<'_, Self>,
    ) -> RequestId {
        let operation = UpdateSmContext {
            context: owner.context,
            nas: None,
            gnb: Some(gnb),
            user_plane: None,
            handover: None,
            location: None,
            release: None,
            after,
        };
        self.send_update(owner.smf, supi, session, operation, ctx)
    }

    /// Tells the SMF of a session what the gNB of the phone said without being asked, such as whether
    /// a new gNB has the session, or which tunnel its gNB wants. Returns the number of the question, if
    /// there is such a session.
    pub(crate) fn report_from_gnb(
        &mut self,
        supi: Supi,
        session: PduSessionId,
        gnb: FromGnb,
        ctx: &mut Ctx<'_, Self>,
    ) -> Option<RequestId> {
        let owner = self.sessions.route(supi, session)?.owner()?;
        Some(self.gnb_said(owner, (supi, session), gnb, None, ctx))
    }

    /// Has the SMFs take down the user plane of a phone whose connection ends (TS 23.502
    /// §4.2.6, step 5). The sessions stay. The AMF goes by what it told the gNB, so it does
    /// not matter which sessions the gNB lists.
    pub(crate) fn suspend_sessions(
        &mut self,
        id: AmfUeNgapId,
        held: &[Delivery],
        ctx: &mut Ctx<'_, Self>,
    ) {
        let (Some(supi), Some(radio)) = (self.phones.supi(id), self.phones.radio(id)) else {
            return;
        };
        let mut sessions = radio.take();
        let activation = self.phones.activation(id).and_then(Option::take);
        let activated = activation
            .iter()
            .flat_map(|activation| activation.waiting());
        for session in activated.chain(held.iter().filter_map(Delivery::follows_release)) {
            if !sessions.contains(&session) {
                sessions.push(session);
            }
        }
        for session in sessions {
            self.change_user_plane(supi, session, UserPlaneState::Deactivated, ctx);
        }
    }

    /// Asks the SMF of a session for a user plane or for the end of one. Returns the number of
    /// the question, if there is such a session.
    pub(crate) fn change_user_plane(
        &mut self,
        supi: Supi,
        session: PduSessionId,
        to: UserPlaneState,
        ctx: &mut Ctx<'_, Self>,
    ) -> Option<RequestId> {
        let route = self.sessions.route(supi, session)?;
        let Owner { smf, context } = route.owner()?;
        let operation = UpdateSmContext {
            context,
            nas: None,
            gnb: None,
            user_plane: Some(to),
            handover: None,
            location: None,
            release: None,
            after: None,
        };
        Some(self.send_update(smf, supi, session, operation, ctx))
    }

    /// Tells the SMFs where the phone is now, if its last gNB could not set up their sessions. They need
    /// not wait any longer before they try again (TS 29.502 §6.1.6.2.4, `ueLocation`).
    pub(crate) fn report_new_place(
        &mut self,
        id: AmfUeNgapId,
        supi: Supi,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let (Some(connection), Some(location)) = (self.phones.connection(id), self.gnb_of(id))
        else {
            return;
        };
        for (session, owner) in self.sessions.failed_elsewhere(supi, connection.gnb) {
            self.sessions.was_set_up(supi, session, None);
            let operation = UpdateSmContext {
                context: owner.context,
                nas: None,
                gnb: None,
                user_plane: None,
                handover: None,
                location: Some(location),
                release: None,
                after: None,
            };
            self.send_update(owner.smf, supi, session, operation, ctx);
        }
    }

    /// Asks the SMF of a session to release it, which tells the phone and the gNB.
    pub(crate) fn ask_for_release(
        &mut self,
        owner: Owner,
        supi: Supi,
        session: PduSessionId,
        cause: ReleaseCause,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let operation = UpdateSmContext {
            context: owner.context,
            nas: None,
            gnb: None,
            user_plane: None,
            handover: None,
            location: None,
            release: Some(cause),
            after: None,
        };
        self.send_update(owner.smf, supi, session, operation, ctx);
    }

    /// Tells the SMF of a session how far a handover is. Returns the number of the question, if
    /// there is such a session.
    pub(crate) fn report_handover(
        &mut self,
        supi: Supi,
        session: PduSessionId,
        state: HandoverState,
        gnb: Option<FromGnb>,
        ctx: &mut Ctx<'_, Self>,
    ) -> Option<RequestId> {
        let route = self.sessions.route(supi, session)?;
        let Owner { smf, context } = route.owner()?;
        let operation = UpdateSmContext {
            context,
            nas: None,
            gnb,
            user_plane: None,
            handover: Some(state),
            location: None,
            release: None,
            after: None,
        };
        Some(self.send_update(smf, supi, session, operation, ctx))
    }

    fn send_update(
        &mut self,
        smf: NodeId,
        supi: Supi,
        session: PduSessionId,
        operation: UpdateSmContext,
        ctx: &mut Ctx<'_, Self>,
    ) -> RequestId {
        let topic = Topic::Update(supi, session, operation.context);
        self.ask_smf(smf, topic, ctx, |id| {
            nsmf::Message::UpdateSmContext(Request { id, operation })
        })
    }

    /// Ends all sessions of a phone that starts anew, at their SMFs and at the gNB where
    /// the phone is connected with the number `id`. The phone does not wait any more for the
    /// answer to a service request from before.
    pub(crate) fn give_up_sessions(
        &mut self,
        id: AmfUeNgapId,
        supi: Supi,
        ctx: &mut Ctx<'_, Self>,
    ) {
        if let Some(activation) = self.phones.activation(id) {
            *activation = None;
        }
        self.pages.answered(supi, ctx);
        for session in self.sessions.of(supi) {
            self.give_up_session(id, supi, session, ctx);
        }
    }

    /// Ends all sessions of a phone that is gone, at their SMFs. The gNB lets go of the
    /// phone as a whole.
    pub(crate) fn end_sessions(&mut self, supi: Supi, ctx: &mut Ctx<'_, Self>) {
        self.pages.answered(supi, ctx);
        for session in self.sessions.of(supi) {
            self.end_session(supi, session, ctx);
        }
    }

    /// Ends a session without a word to the phone, if there is one with this number.
    pub(crate) fn give_up_session(
        &mut self,
        id: AmfUeNgapId,
        supi: Supi,
        session: PduSessionId,
        ctx: &mut Ctx<'_, Self>,
    ) {
        self.end_session(supi, session, ctx);
        self.release_at_gnb(id, session, ctx);
    }

    fn end_session(&mut self, supi: Supi, session: PduSessionId, ctx: &mut Ctx<'_, Self>) {
        if let Some(route) = self.sessions.remove(supi, session) {
            ctx.emit(|| Event::SessionGivenUp { supi, session });
            // An SMF that has not named its context yet is told once it does.
            if let Some(owner) = route.owner() {
                self.release_context(owner, ctx);
            }
        }
    }

    /// Asks an SMF to end a session (TS 29.502 §5.2.2.4).
    pub(super) fn release_context(&mut self, owner: Owner, ctx: &mut Ctx<'_, Self>) {
        let Owner { smf, context } = owner;
        let operation = ReleaseSmContext { context };
        self.ask_smf(smf, Topic::Release, ctx, |id| {
            nsmf::Message::ReleaseSmContext(Request { id, operation })
        });
    }

    /// Has the gNB let go of a session that it has, or may have. Without this, it would refuse
    /// another one with the same number (TS 38.413 §8.2.1.4).
    pub(crate) fn release_at_gnb(
        &mut self,
        id: AmfUeNgapId,
        session: PduSessionId,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let connection = self.phones.connection(id);
        let radio = self.phones.radio(id);
        let radio = radio.filter(|radio| radio.is_set_up(session));
        let (Some(connection), Some(radio)) = (connection, radio) else {
            return;
        };
        let cause = Cause::Nas(CauseNas::NormalRelease);
        let transfer = match (ReleaseCommandTransfer { cause }).encode() {
            Ok(transfer) => transfer,
            Err(error) => return ctx.emit(|| Event::NotSent(error)),
        };
        radio.told(session, Task::Release, (Client::Amf, None), ctx.now());
        let command = PduSessionResourceReleaseCommand {
            amf_ue_id: id,
            ran_ue_id: connection.ran_id,
            nas: None,
            sessions: [SessionItem { session, transfer }].into(),
        };
        send_ngap(connection.gnb, &command.into(), ctx);
    }
}

/// Whether a gNB refuses to set a session up because it has it (TS 38.413 §8.2.1.4). This is meant
/// for the SMF, but only the AMF can have the old one released before the next try.
fn has_it_already(refusal: &Transfer) -> bool {
    let cause = Cause::RadioNetwork(CauseRadioNetwork::MultiplePduSessionIdInstances);
    SetupFailureTransfer::decode(&refusal.0).is_ok_and(|refusal| refusal.cause == cause)
}
