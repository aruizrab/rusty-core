//! What SMFs have for phones and gNBs.

use alloc::{vec, vec::Vec};

use rusty_core_codec::{
    nas::{DlNasTransport, NasContainer, Timer as BackOff},
    ngap::{
        self, AmfUeNgapId, NasPdu, PduSessionResourceModifyRequest,
        PduSessionResourceReleaseCommand, PduSessionResourceSetupRequest, SessionItem,
        SessionToModify, SessionToSetUp,
    },
    sbi::{
        Arrival, Request, RequestId, Response, ResponseTo,
        namf::{self, N1N2MessageTransfer, Transferred},
        nsmf::{
            self, CreateSmContext, NotifySmContextStatus, SmContextCreated, ToGnb, UpdateError,
            UpdateSmContext, Updated, UserPlaneState,
        },
    },
};
use rusty_core_node::{Ctx, NodeId, Time};
use rusty_core_types::{PduSessionId, Supi};

use super::{
    Delivery, GnbPart,
    contexts::{Owner, State, Topic},
    radio::{Client, Task},
};
use crate::{Amf, Event, Message, n2::send_ngap, phones::Reach};

impl Amf {
    /// An SMF has something on its own (TS 29.518 §5.2.2.3.1).
    pub(super) fn transfer_requested(
        &mut self,
        smf: NodeId,
        request: Request<N1N2MessageTransfer>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let id = request.id;
        match self.sessions.transfers.receive(smf, id, ctx.now()) {
            Arrival::New => {}
            // The answer follows, and does for both.
            Arrival::Open => return ctx.emit(|| Event::Ignored),
            Arrival::Answered(result) => return send_transfer_answer(smf, id, result, ctx),
        }
        let N1N2MessageTransfer {
            supi,
            session,
            context,
            slice,
            nas,
            gnb,
            skip_if_idle,
            notify,
            recovery_time,
        } = request.operation;
        let is_former = self.is_from_former_life(smf, recovery_time, ctx);
        // This is checked now and not when the message is sent, because the SMF may give
        // the session up while the message waits, such as one that refuses the session.
        let owner = match self.phones.reach(supi) {
            // It means a session that is gone, and not the one that now has its number.
            _ if is_former => Err(namf::Error::ContextNotFound),
            Reach::Unknown => Err(namf::Error::ContextNotFound),
            Reach::Registering(_) | Reach::Accepted(_) => Err(namf::Error::RegistrationOngoing),
            Reach::Idle | Reach::ChangingKeys(_) | Reach::HandingOver(_) | Reach::Registered(_) => {
                let owner = Owner { smf, context };
                self.sessions.next_transfer(owner, supi, session, id)
            }
        };
        match owner {
            Ok(owner) => {
                let gnb = gnb.map(|command| GnbPart {
                    owner,
                    slice,
                    command,
                });
                let delivery = Delivery {
                    nas,
                    gnb,
                    skip_if_idle,
                    asked_by: Some((smf, id)),
                    notify,
                    ..Delivery::new(supi, session)
                };
                self.deliver(delivery, ctx);
            }
            Err(error) => {
                ctx.emit(|| Event::TransferRefused(error));
                self.answer_transfer(smf, id, Err(error), ctx);
            }
        }
    }

    /// An SMF made a context for a session, or refused to.
    pub(super) fn creation_answered(
        &mut self,
        smf: NodeId,
        response: ResponseTo<CreateSmContext>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Response { id, result, .. } = response;
        let before = self.sessions.created.receive(smf, id, ctx.now());
        if let Ok(created) = &result
            && before == Arrival::New
        {
            self.sessions.created.answer(smf, id, created.context);
        }
        let Some(Topic::Creation(supi, session)) = self.answered_by_smf(smf, id, ctx) else {
            ctx.emit(|| Event::Ignored);
            // A very late copy of the question can have opened a session. The answer that named a
            // session of a phone can arrive twice, too, and a very late one looks new.
            if let Ok(SmContextCreated { context, .. }) = result
                && before != Arrival::Answered(context)
            {
                let owner = Owner { smf, context };
                if !self.sessions.has(owner) {
                    self.release_context(owner, ctx);
                }
            }
            return;
        };
        let gone = self.sessions.gone.remove(&id).unwrap_or_default();
        let route = self.sessions.route(supi, session);
        let waiting = route.filter(|route| route.state == State::Asked(id));
        match (waiting, result) {
            // It said so before this arrived.
            (Some(_), Ok(created)) if gone.contains(&created.context) => {
                self.sessions.remove(supi, session);
                ctx.emit(|| Event::SessionReleased { supi, session });
            }
            (Some(mut route), Ok(created)) => {
                route.state = State::Known(created.context);
                self.sessions.insert(supi, session, route);
                // The phone can have lost the slice while the SMF made the context.
                if let Some(id) = self.phones.id_of(supi) {
                    self.end_if_slice_is_lost(id, supi, session, ctx);
                }
            }
            (Some(_), Err(error)) => {
                self.sessions.remove(supi, session);
                if error.nas.is_some() {
                    let delivery = Delivery {
                        nas: error.nas,
                        ..Delivery::new(supi, session)
                    };
                    self.deliver(delivery, ctx);
                }
            }
            // The phone does not want this session any more.
            (None, Ok(created)) => {
                let context = created.context;
                self.release_context(Owner { smf, context }, ctx);
            }
            (None, Err(_)) => {}
        }
    }

    /// An SMF answers what a phone or a gNB said.
    pub(super) fn update_answered(
        &mut self,
        smf: NodeId,
        response: ResponseTo<UpdateSmContext>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let topic = self.answered_by_smf(smf, response.id, ctx);
        let Some(Topic::Update(supi, session, context)) = topic else {
            return ctx.emit(|| Event::Ignored);
        };
        let owner = Owner { smf, context };
        let mut result = response.result;
        let is_gone = matches!(&result, Err(error) if error.error == nsmf::Error::ContextNotFound);
        let id = self.phones.id_of(supi);
        let moves_tunnel = id.is_some_and(|id| {
            let change = self.phones.tunnel_move(id);
            change.is_some_and(|change| change.waits_for(response.id))
        });
        if let Some(id) =
            id.filter(|id| moves_tunnel || self.phones.is_waiting_to_move(*id, response.id))
        {
            if is_gone && self.sessions.is_current(supi, session, owner) {
                self.session_lost(supi, session, ctx);
            }
            let about = (response.id, session);
            if moves_tunnel {
                return self.tunnel_moved(id, supi, about, result, ctx);
            }
            if self.phones.path_switch(id).is_some() {
                return self.switch_answered(id, supi, about, result, ctx);
            }
            return self.handover_answered(id, supi, about, result, ctx);
        }
        // The handover ended since.
        let (Ok(Updated { gnb, .. }) | Err(UpdateError { gnb, .. })) = &mut result;
        gnb.take_if(|command| is_about_move(command));
        // The connection for which this was can have ended since, or the gNB has the session.
        if let Ok(Updated { gnb, .. }) = &mut result
            && !self.needs_set_up(supi, response.id)
        {
            gnb.take_if(|command| matches!(command, ToGnb::SetUp(_)));
        }
        // The session can be gone since.
        if self.sessions.is_current(supi, session, owner) {
            self.apply_update(owner, supi, session, result, ctx);
        }
        self.activation_answered(supi, response.id, ctx);
    }

    fn apply_update(
        &mut self,
        owner: Owner,
        supi: Supi,
        session: PduSessionId,
        result: Result<Updated, UpdateError>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(route) = self.sessions.route(supi, session) else {
            return;
        };
        let (Updated { nas, gnb }, error) = match result {
            Ok(updated) => (updated, None),
            Err(UpdateError {
                error, nas, gnb, ..
            }) => (Updated { nas, gnb }, Some(error)),
        };
        if error == Some(nsmf::Error::ContextNotFound) {
            self.session_lost(supi, session, ctx);
        }
        // What came too late may have been the wish to end the session, which still stands.
        if error == Some(nsmf::Error::TimedOutRequest)
            && let Some(id) = self.phones.id_of(supi)
        {
            self.end_if_slice_is_lost(id, supi, session, ctx);
        }
        if nas.is_some() || gnb.is_some() {
            let gnb = gnb.map(|command| GnbPart {
                owner,
                slice: route.slice,
                command,
            });
            let delivery = Delivery {
                nas,
                gnb,
                ..Delivery::new(supi, session)
            };
            self.deliver(delivery, ctx);
        }
    }

    /// An SMF says that a session is gone (TS 29.502 §5.2.2.5). It can also mean an older
    /// session with the same number, which the AMF does not have any more.
    pub(super) fn session_gone(
        &mut self,
        smf: NodeId,
        request: &Request<NotifySmContextStatus>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let NotifySmContextStatus {
            supi,
            session,
            context,
        } = request.operation;
        let owner = Owner { smf, context };
        let route = self.sessions.route(supi, session);
        let route = route.filter(|route| route.smf == smf);
        if let Some(State::Asked(question)) = route.map(|route| route.state) {
            // The answer that names the session can be slower than this.
            let gone = self.sessions.gone.entry(question).or_default();
            gone.push(context);
        }
        let result = if self.sessions.is_current(supi, session, owner) {
            self.sessions.remove(supi, session);
            ctx.emit(|| Event::SessionReleased { supi, session });
            Ok(())
        } else {
            Err(nsmf::Error::ContextNotFound)
        };
        let response = nsmf::Message::NotifySmContextStatusResponse(request.respond(result));
        ctx.send(smf, Message::Nsmf(response));
    }

    /// Lets the connection of a phone go that comes back on another one. Returns the messages that
    /// wait for the phone itself. What waited for the gNB fails, as for any lost connection.
    pub(crate) fn leave_connection(
        &mut self,
        old: AmfUeNgapId,
        ctx: &mut Ctx<'_, Self>,
    ) -> Vec<Delivery> {
        let held = self.phones.take_held(old);
        let (messages, others): (Vec<_>, _) = held.into_iter().partition(Delivery::is_for_phone);
        for other in others {
            self.hold(old, other, ctx);
        }
        self.replace(old, ctx);
        let for_phone = |message| Delivery {
            // The new gNB does not have the session.
            gnb: None,
            ..message
        };
        messages.into_iter().map(for_phone).collect()
    }

    /// Handles what waited for a phone to switch to new keys or to another gNB.
    pub(crate) fn deliver_held(&mut self, held: Vec<Delivery>, ctx: &mut Ctx<'_, Self>) {
        for delivery in held {
            self.deliver(delivery, ctx);
        }
    }

    /// Sends what waited for a phone that is about to do something else, which would have others
    /// wait or be refused.
    pub(crate) fn deliver_now(
        &mut self,
        id: AmfUeNgapId,
        held: Vec<Delivery>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        for delivery in held {
            let result = self.pass_on(id, &delivery, ctx);
            self.report_delivery(&delivery, result, ctx);
        }
    }

    /// Handles what waited for a phone once it is registered again, after an update or a change of
    /// its keys. All of it is sent, unless the keys have too few counts left, because the phone got
    /// no new ones. Then messages for the phone are refused, or dropped if no SMF asked for the
    /// delivery. Waiting on would ask for new keys again at once, for as long as the AUSF fails.
    pub(crate) fn deliver_again(
        &mut self,
        id: AmfUeNgapId,
        held: Vec<Delivery>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        for delivery in held {
            if delivery.nas.is_some() && self.phones.saves_counts(id) {
                self.report_delivery(&delivery, Err(namf::Error::InsufficientResources), ctx);
            } else {
                self.deliver(delivery, ctx);
            }
        }
    }

    /// Sends something to a phone or its gNB, and tells the SMF what became of it if it
    /// asked for that.
    pub(super) fn deliver(&mut self, delivery: Delivery, ctx: &mut Ctx<'_, Self>) {
        let reach = self.phones.reach(delivery.supi);
        let result = match reach {
            Reach::ChangingKeys(id) | Reach::HandingOver(id) => {
                return self.hold(id, delivery, ctx);
            }
            // What is only for the gNB uses up no counts.
            Reach::Registered(id) if delivery.nas.is_some() && self.phones.saves_counts(id) => {
                self.hold(id, delivery, ctx);
                // An earlier try to get new keys may have failed.
                return self.renew_keys_if_needed(id, ctx);
            }
            Reach::Registered(id) => self.pass_on(id, &delivery, ctx),
            // A new request of an SMF is refused then. This is an answer of one, which nobody would
            // send again, or a request that waited before.
            Reach::Accepted(id) if self.phones.is_updating(id) => {
                return self.hold(id, delivery, ctx);
            }
            Reach::Registering(_) | Reach::Accepted(_) => {
                if delivery.asked_by.is_none() {
                    self.is_not_set_up(&delivery, ctx);
                }
                Err(namf::Error::RegistrationOngoing)
            }
            Reach::Idle => self.deliver_to_idle(&delivery, ctx),
            Reach::Unknown => Err(namf::Error::ContextNotFound),
        };
        self.report_delivery(&delivery, result, ctx);
        // These messages use up the counts of the keys too.
        if let Reach::Registered(id) = reach {
            self.renew_keys_if_needed(id, ctx);
        }
    }

    /// Reports what became of something, also to the SMF if it asked for that.
    fn report_delivery(
        &mut self,
        delivery: &Delivery,
        result: Result<Transferred, namf::Error>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        if let Err(error) = result {
            ctx.emit(|| Event::TransferRefused(error));
        }
        if let Some((smf, id)) = delivery.asked_by {
            self.answer_transfer(smf, id, result, ctx);
        }
    }

    fn answer_transfer(
        &mut self,
        smf: NodeId,
        id: RequestId,
        result: Result<Transferred, namf::Error>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        self.sessions.transfers.answer(smf, id, result);
        send_transfer_answer(smf, id, result, ctx);
    }

    /// The phone registers from the start, so its gNB does not get a session that it asked for
    /// before. The SMF has to take the user plane down again, and nobody else would tell it if the
    /// connection ended now.
    fn is_not_set_up(&mut self, delivery: &Delivery, ctx: &mut Ctx<'_, Self>) {
        if let Some(part) = &delivery.gnb
            && matches!(part.command, ToGnb::SetUp(_))
        {
            let to = UserPlaneState::Deactivated;
            self.change_user_plane(delivery.supi, delivery.session, to, ctx);
        }
    }

    /// What becomes of something for a phone that is registered but not connected (TS 29.518
    /// §5.2.2.3.1.2).
    fn deliver_to_idle(
        &mut self,
        delivery: &Delivery,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<Transferred, namf::Error> {
        match delivery.gnb.as_ref().map(|part| &part.command) {
            // This holds even if the message for the phone can be skipped. The specifications
            // disagree here: TS 23.502 §4.3.4.2 step 3b answers that the message was not
            // transferred, with no exception for a request that also has a part for the gNB.
            // TS 29.518 demands this error and only recommends that answer, and it defines the
            // protocol, so it wins. An SMF that releases a session must expect the error.
            // One that changes a session finds out in the same way.
            Some(ToGnb::Release(_) | ToGnb::Modify(_)) => Err(namf::Error::UeInCmIdle),
            // Only the answer to a question about a handover or a tunnel can say this.
            Some(
                ToGnb::HandOver(_)
                | ToGnb::DoNotHandOver(_)
                | ToGnb::PathSwitched(_)
                | ToGnb::PathNotSwitched(_)
                | ToGnb::TunnelMoved(_)
                | ToGnb::TunnelNotMoved(_),
            ) => Err(namf::Error::SystemFailure),
            None if delivery.skip_if_idle => Ok(Transferred::Skipped),
            // Packets wait for the phone. The SMF is asked again for what the gNB needs, once the
            // phone is there (TS 23.502 §4.2.3.3, step 3b).
            Some(ToGnb::SetUp(_)) if delivery.nas.is_none() => {
                let session = delivery.session;
                let notify = delivery.asked_by.zip(delivery.notify);
                let notify = notify.map(|((smf, _), context)| (smf, context));
                self.page(delivery.supi, session, notify, ctx)
            }
            // The phone lost its connection while the session was set up for it.
            Some(ToGnb::SetUp(_)) | None => Err(namf::Error::UeNotReachable),
        }
    }

    /// Lets something wait until the phone has its new keys, its new gNB or its new registration,
    /// unless too much does already. Then it is dropped, and the SMF learns that if it asked for
    /// the delivery. What it only answered to the phone or the gNB is lost like a message on the
    /// radio.
    pub(crate) fn hold(&mut self, id: AmfUeNgapId, delivery: Delivery, ctx: &mut Ctx<'_, Self>) {
        if let Some(delivery) = self.phones.hold(id, delivery) {
            let error = namf::Error::InsufficientResources;
            self.report_delivery(&delivery, Err(error), ctx);
        }
    }

    /// Sends it to a phone that is connected (TS 23.502 §4.3.2.2.1, step 12, and
    /// §4.3.4.2, step 4).
    fn pass_on(
        &mut self,
        id: AmfUeNgapId,
        delivery: &Delivery,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<Transferred, namf::Error> {
        if self.is_being_set_up(id, delivery, ctx.now()) {
            return Ok(Transferred::Initiated);
        }
        let result = self.send_delivery(id, delivery, ctx);
        if result.is_ok()
            && let Some(part) = &delivery.gnb
            && let ToGnb::SetUp(transfer) = &part.command
            && let Some(radio) = self.phones.radio(id)
        {
            radio.told_set_up(delivery.session, transfer.clone());
        }
        if result.is_ok()
            && delivery.nas.is_some()
            && let Some(by) = delivery.asked_by
            && let Some(radio) = self.phones.radio(id)
        {
            radio.told_phone(delivery.session, by);
        }
        result
    }

    fn send_delivery(
        &mut self,
        id: AmfUeNgapId,
        delivery: &Delivery,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<Transferred, namf::Error> {
        let session = delivery.session;
        let connection = self.phones.connection(id);
        let connection = connection.ok_or(namf::Error::SystemFailure)?;
        // It may have waited until the phone gave the session up.
        if let Some(GnbPart {
            owner,
            command: ToGnb::SetUp(_) | ToGnb::Modify(_),
            ..
        }) = delivery.gnb
            && !self.sessions.is_current(delivery.supi, session, owner)
        {
            return Err(namf::Error::ContextNotFound);
        }
        if self.sets_up_again(id, delivery) {
            // The SMF does not know that the gNB has it, or may have it.
            self.release_at_gnb(id, session, ctx);
            if let Some(radio) = self.phones.radio(id) {
                let next = Delivery {
                    asked_by: None,
                    ..delivery.clone()
                };
                radio.set_up_next(session, next);
            }
            return Ok(Transferred::Initiated);
        }
        let nas = match &delivery.nas {
            Some(payload) => Some(
                self.wrap(id, delivery, payload, ctx)
                    .ok_or(namf::Error::SystemFailure)?,
            ),
            None => None,
        };
        let Some(GnbPart {
            owner,
            slice,
            command,
        }) = &delivery.gnb
        else {
            let nas = nas.ok_or(namf::Error::MandatoryIeMissing)?;
            // What can be protected also fits into NGAP, so this does not fail today.
            return if self.send_nas(id, nas, ctx) {
                Ok(Transferred::Initiated)
            } else {
                Err(namf::Error::SystemFailure)
            };
        };
        let (amf_ue_id, ran_ue_id) = (id, connection.ran_id);
        let (task, message): (_, ngap::Message) = match command {
            ToGnb::SetUp(transfer) => {
                let request = PduSessionResourceSetupRequest {
                    amf_ue_id,
                    ran_ue_id,
                    nas: None,
                    sessions: vec![SessionToSetUp {
                        session,
                        // The phone gets it only if the gNB can set the session up
                        // (TS 38.413 §8.2.1.2).
                        nas,
                        slice: *slice,
                        transfer: transfer.clone(),
                    }],
                    ue_ambr: self.limit_for_session(id),
                };
                (Task::SetUp, request.into())
            }
            ToGnb::Modify(transfer) => {
                let request = PduSessionResourceModifyRequest {
                    amf_ue_id,
                    ran_ue_id,
                    sessions: vec![SessionToModify {
                        session,
                        // The same (TS 38.413 §8.2.3.2).
                        nas,
                        transfer: transfer.clone(),
                    }],
                };
                (Task::Modify, request.into())
            }
            ToGnb::Release(transfer) => {
                let command = PduSessionResourceReleaseCommand {
                    amf_ue_id,
                    ran_ue_id,
                    nas,
                    sessions: vec![SessionItem {
                        session,
                        transfer: transfer.clone(),
                    }],
                };
                (Task::Release, command.into())
            }
            ToGnb::HandOver(_)
            | ToGnb::DoNotHandOver(_)
            | ToGnb::PathSwitched(_)
            | ToGnb::PathNotSwitched(_)
            | ToGnb::TunnelMoved(_)
            | ToGnb::TunnelNotMoved(_) => return Err(namf::Error::SystemFailure),
        };
        if !send_ngap(connection.gnb, &message, ctx) {
            return Err(namf::Error::SystemFailure);
        }
        if let Some(radio) = self.phones.radio(id) {
            let asked_by = delivery.asked_by.map(|(_, id)| id);
            radio.told(session, task, (Client::Smf(*owner), asked_by), ctx.now());
        }
        Ok(Transferred::Initiated)
    }

    /// Whether the gNB is at just this already. When a phone comes back by itself while packets wait
    /// for it, the SMF hears of both and asks for the same twice. If the gNB let go of the session
    /// for that, it would lose what the phone sends at once.
    fn is_being_set_up(&mut self, id: AmfUeNgapId, delivery: &Delivery, now: Time) -> bool {
        let Some(GnbPart {
            owner,
            command: ToGnb::SetUp(transfer),
            ..
        }) = &delivery.gnb
        else {
            return false;
        };
        delivery.nas.is_none()
            && self
                .phones
                .radio(id)
                .is_some_and(|radio| radio.is_setting_up(delivery.session, (*owner, transfer), now))
    }

    /// Whether the gNB has to set a session up that it has already, or may have.
    fn sets_up_again(&mut self, id: AmfUeNgapId, delivery: &Delivery) -> bool {
        let sets_up =
            matches!(&delivery.gnb, Some(part) if matches!(part.command, ToGnb::SetUp(_)));
        let radio = self.phones.radio(id);
        sets_up && radio.is_some_and(|radio| radio.is_set_up(delivery.session))
    }

    /// Puts a session message in one of the AMF (TS 24.501 §5.4.5.3.2 a and e).
    fn wrap(
        &mut self,
        id: AmfUeNgapId,
        delivery: &Delivery,
        payload: &NasContainer,
        ctx: &mut Ctx<'_, Self>,
    ) -> Option<NasPdu> {
        let message = DlNasTransport {
            session: delivery.session,
            payload: payload.clone(),
            cause: delivery.cause,
            back_off: delivery.back_off.map(BackOff::Seconds),
        };
        self.protect(id, message, ctx)
    }
}

impl Delivery {
    /// The session that it sets up after a release that the AMF ordered. The SMF got its answer
    /// before that, so it has to hear in another way if nothing comes of it.
    pub(crate) fn follows_release(&self) -> Option<PduSessionId> {
        let sets_up = matches!(&self.gnb, Some(part) if matches!(part.command, ToGnb::SetUp(_)));
        (sets_up && self.asked_by.is_none()).then_some(self.session)
    }

    /// Whether the phone needs it also without what the gNB would do.
    const fn is_for_phone(&self) -> bool {
        let has_part = matches!(
            &self.gnb,
            Some(part) if matches!(part.command, ToGnb::SetUp(_) | ToGnb::Modify(_))
        );
        self.nas.is_some() && !has_part
    }

    /// Whether it has the gNB release the session with this number.
    pub(crate) fn releases(&self, session: PduSessionId) -> bool {
        let part = self.gnb.as_ref();
        self.session == session
            && part.is_some_and(|part| matches!(part.command, ToGnb::Release(_)))
    }

    /// For the session with this number. It has no content yet.
    pub(super) const fn new(supi: Supi, session: PduSessionId) -> Self {
        Self {
            supi,
            session,
            nas: None,
            cause: None,
            back_off: None,
            gnb: None,
            skip_if_idle: false,
            asked_by: None,
            notify: None,
        }
    }
}

/// Whether a gNB needs this only while a phone or its packets move.
const fn is_about_move(command: &ToGnb) -> bool {
    match command {
        ToGnb::HandOver(_)
        | ToGnb::DoNotHandOver(_)
        | ToGnb::PathSwitched(_)
        | ToGnb::PathNotSwitched(_)
        | ToGnb::TunnelMoved(_)
        | ToGnb::TunnelNotMoved(_) => true,
        ToGnb::SetUp(_) | ToGnb::Modify(_) | ToGnb::Release(_) => false,
    }
}

fn send_transfer_answer(
    smf: NodeId,
    id: RequestId,
    result: Result<Transferred, namf::Error>,
    ctx: &mut Ctx<'_, Amf>,
) {
    let response = namf::Message::N1N2MessageTransferResponse(Response::to(id, result));
    ctx.send(smf, Message::Namf(response));
}
