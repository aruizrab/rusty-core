//! Handover over N2 (TS 23.502 §4.9.1.3, TS 38.413 §8.4): the old gNB asks the AMF to have
//! another gNB take over a phone.
//!
//! The phone has two connections meanwhile, one at each gNB and each with its own number. It
//! belongs to the old one, and changes to the new one once it is there. What others have for the
//! phone or its gNB waits until the end (TS 23.502 §4.9.1.3.1).

use alloc::vec::Vec;
use core::time::Duration;

use rusty_core_codec::{
    ngap::{
        AmfUeNgapId, BearerStatus, Cause, CauseRadioNetwork, CriticalityDiagnostics,
        DownlinkRanStatusTransfer, HandoverCancel, HandoverCancelAcknowledge, HandoverCommand,
        HandoverFailure, HandoverNotify, HandoverPreparationFailure, HandoverRefusedTransfer,
        HandoverRequest, HandoverRequestAcknowledge, HandoverRequired, HandoverTarget,
        HandoverType, NasNonDeliveryIndication, SessionItem, SessionToTakeOver,
        SetupFailureTransfer, Transfer,
    },
    sbi::{
        RequestId,
        nsmf::{FromGnb, HandoverState, ToGnb, UpdateError, Updated, UserPlaneState},
    },
    session::{Ambr, BitRate},
};
use rusty_core_node::{Ctx, NodeId, TimerId};
use rusty_core_types::{PduSessionId, Supi, Tai};
use serde::{Deserialize, Serialize};

use crate::{
    Amf, Event, Timer,
    n2::{report_ignored, send_ngap},
    phones::{Connection, ToldLimit},
    sessions::contexts::Owner,
};

/// How long the SMFs may take each time, before the phone moves without the sessions of those that
/// did not answer (TS 23.502 §4.9.1.3.2, step 8). Our choice: short, because a gNB does not wait
/// long.
pub(crate) const SMF_TIMEOUT: Duration = Duration::from_secs(1);
/// How long the new gNB may take, and then the phone. Our choice: longer than a gNB should wait,
/// so that this only matters if its messages are lost.
pub(crate) const TIMEOUT: Duration = Duration::from_secs(10);

/// How long the old gNB keeps a phone that has arrived at the new one. Our choice: longer than a
/// packet takes from the data network, and shorter than a gNB waits for the end of a handover.
pub(crate) const TIME_TO_FORWARD: Duration = Duration::from_secs(1);

pub(crate) const FAILED: Cause =
    Cause::RadioNetwork(CauseRadioNetwork::HoFailureInTarget5gcNgranNodeOrTargetSystem);

/// The phone does something else.
pub(crate) const NOT_NOW: Cause = Cause::RadioNetwork(CauseRadioNetwork::HoTargetNotAllowed);

const UNSPECIFIED: Cause = Cause::RadioNetwork(CauseRadioNetwork::Unspecified);

/// The subscription need not say how much a phone may send, but the new gNB has to be told. This
/// is the most that a message can say (TS 38.413 §9.3.1.4).
const NO_LIMIT: BitRate = BitRate::MAX;

/// A handover that is under way.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Handover {
    /// The number of the phone at the new gNB.
    new_id: AmfUeNgapId,
    /// The new gNB.
    gnb: NodeId,
    /// The tracking area of the new cell.
    tracking_area: Tai,
    timer: TimerId,
    stage: Stage,
    /// What the SMFs have not answered yet.
    questions: Vec<RequestId>,
    /// The sessions whose SMF prepares to move them.
    moving: Vec<PduSessionId>,
    /// The sessions that the old gNB named, and once the new one has answered, those that it took.
    taken: Vec<(PduSessionId, Owner)>,
    /// What was not understood in the request of the old gNB, which its answer has to say
    /// (TS 38.413 §10.3.4.2).
    ignored: Option<CriticalityDiagnostics>,
    /// The sessions that do not move, and what the old gNB is told about them.
    staying: Vec<SessionItem>,
    /// The most that all sessions of the phone may use together, as the new gNB knows it.
    limit: Option<Ambr>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Stage {
    /// The SMFs were asked what the new gNB needs.
    Preparing {
        cause: Cause,
        /// From the old gNB for the new one.
        container: Transfer,
        sessions: Vec<SessionToTakeOver>,
    },
    /// The new gNB was asked to take the phone.
    Requested,
    /// The new gNB waits for the phone, and the SMFs were told about its tunnels.
    Accepted {
        /// From the new gNB for the old one.
        container: Transfer,
        sessions: Vec<SessionItem>,
    },
    /// The old gNB was told to send the phone there.
    Commanded,
}

impl Handover {
    pub(crate) const fn gnb(&self) -> NodeId {
        self.gnb
    }

    /// The number that the phone gets at the new gNB.
    pub(crate) const fn new_id(&self) -> AmfUeNgapId {
        self.new_id
    }

    /// Whether it waits for this answer of an SMF.
    pub(crate) fn waits_for(&self, question: RequestId) -> bool {
        self.questions.contains(&question)
    }

    /// Whether this gNB was or will be asked to take the phone, and has not answered.
    pub(crate) fn waits_for_gnb(&self, gnb: NodeId) -> bool {
        self.gnb == gnb && matches!(self.stage, Stage::Preparing { .. } | Stage::Requested)
    }

    /// Whether the SMF of a session has not answered yet.
    fn waits_for_smf(&self, session: PduSessionId) -> bool {
        match &self.stage {
            Stage::Preparing { sessions, .. } => {
                !sessions.iter().any(|item| item.session == session)
            }
            Stage::Accepted { sessions, .. } => {
                !sessions.iter().any(|item| item.session == session)
            }
            Stage::Requested | Stage::Commanded => false,
        }
    }

    /// The SMF does not move a session.
    fn stays(&mut self, session: PduSessionId, transfer: Option<Transfer>) {
        self.moving.retain(|other| *other != session);
        let transfer = transfer.or_else(|| HandoverRefusedTransfer { cause: FAILED }.encode().ok());
        let item = transfer.map(|transfer| SessionItem { session, transfer });
        self.staying.extend(item);
    }
}

impl Amf {
    /// Preparation, steps 1 to 4: asks the SMFs of the sessions.
    pub(crate) fn handover_required(
        &mut self,
        id: AmfUeNgapId,
        request: HandoverRequired,
        ignored: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let target = request.target;
        let gnb = self.gnb_for(&target);
        // The request came twice, because only one is ongoing for a phone (TS 38.413 §8.4.1.1). A
        // refusal would look like the answer to the first one.
        let handover = self.phones.handover(id);
        if handover.is_some_and(|handover| Some(handover.gnb) == gnb) {
            return ctx.emit(|| Event::HandoverUnderWay(id));
        }
        // The gNB can try again later if the phone is busy.
        let supi = self.phones.supi(id).filter(|_| self.phones.can_move(id));
        let refusal = match (gnb, supi) {
            _ if request.handover_type != HandoverType::Within5g => FAILED,
            (None, _) => Cause::RadioNetwork(CauseRadioNetwork::UnknownTargetId),
            (_, None) => Cause::RadioNetwork(CauseRadioNetwork::HoTargetNotAllowed),
            // Its gNB should know that, but may have lost the message that says so.
            _ if !self.is_served_in(id, target.tai) => {
                Cause::RadioNetwork(CauseRadioNetwork::HoTargetNotAllowed)
            }
            (Some(gnb), Some(supi)) => {
                return self.prepare_handover(id, supi, gnb, (request, ignored), ctx);
            }
        };
        self.refuse_handover(id, refusal, ignored, ctx);
    }

    /// The gNB with this identity, if it serves the tracking area.
    fn gnb_for(&self, target: &HandoverTarget) -> Option<NodeId> {
        let is_meant = |gnb: &crate::Gnb| {
            (gnb.plmn, gnb.id) == (target.gnb.plmn, target.gnb.gnb)
                && target.tai.plmn == self.config.guami.plmn
                && gnb.tracking_areas.contains_key(&target.tai.tac)
        };
        let mut gnbs = self.gnbs.iter();
        gnbs.find(|(_, gnb)| is_meant(gnb)).map(|(node, _)| *node)
    }

    fn prepare_handover(
        &mut self,
        id: AmfUeNgapId,
        supi: Supi,
        gnb: NodeId,
        (request, ignored): (HandoverRequired, Option<CriticalityDiagnostics>),
        ctx: &mut Ctx<'_, Self>,
    ) {
        let mut handover = Handover {
            new_id: self.phones.new_id(),
            gnb,
            tracking_area: request.target.tai,
            timer: ctx.set_timer(SMF_TIMEOUT, Timer::Handover(id)),
            stage: Stage::Preparing {
                // The new gNB has to get one, also if the old one gave none that is understood.
                cause: request.cause.unwrap_or(UNSPECIFIED),
                container: request.container,
                sessions: Vec::new(),
            },
            questions: Vec::new(),
            moving: Vec::new(),
            taken: Vec::new(),
            ignored,
            staying: Vec::new(),
            limit: None,
        };
        for SessionItem { session, transfer } in request.sessions {
            // The gNB should not name one twice.
            let is_same = |item: &SessionItem| item.session == session;
            if handover.moving.contains(&session) || handover.staying.iter().any(is_same) {
                continue;
            }
            let route = self.sessions.route(supi, session);
            let owner = route.and_then(|route| route.owner());
            handover.taken.extend(owner.map(|owner| (session, owner)));
            let said = Some(FromGnb::HandoverRequired(transfer));
            let state = HandoverState::Preparing;
            if let Some(question) = self.report_handover(supi, session, state, said, ctx) {
                handover.questions.push(question);
                handover.moving.push(session);
            } else {
                handover.stays(session, None);
            }
        }
        ctx.emit(|| Event::HandoverStarted { phone: id, gnb });
        self.drop_not_delivered(id, ctx);
        self.phones.keep_not_delivered(id);
        self.phones.begin_handover(id, handover.new_id, handover);
        self.go_on(id, ctx);
    }

    /// An SMF has answered a question of the handover.
    pub(crate) fn handover_answered(
        &mut self,
        id: AmfUeNgapId,
        supi: Supi,
        (question, session): (RequestId, PduSessionId),
        result: Result<Updated, UpdateError>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let route = self.sessions.route(supi, session);
        let Some(handover) = self.phones.handover(id) else {
            return;
        };
        handover.questions.retain(|other| *other != question);
        let gnb = match result {
            Ok(Updated { gnb, .. }) | Err(UpdateError { gnb, .. }) => gnb,
        };
        match (&mut handover.stage, gnb, route) {
            (Stage::Preparing { sessions, .. }, Some(ToGnb::SetUp(transfer)), Some(route)) => {
                let slice = route.slice;
                sessions.push(SessionToTakeOver {
                    session,
                    slice,
                    transfer,
                });
            }
            (Stage::Accepted { sessions, .. }, Some(ToGnb::HandOver(transfer)), Some(_)) => {
                sessions.push(SessionItem { session, transfer });
            }
            (_, Some(ToGnb::DoNotHandOver(transfer)), _) => {
                handover.stays(session, Some(transfer));
            }
            _ => handover.stays(session, None),
        }
        self.go_on(id, ctx);
    }

    /// Goes on once all SMFs have answered. Without any session that moves, the phone cannot move
    /// either.
    fn go_on(&mut self, id: AmfUeNgapId, ctx: &mut Ctx<'_, Self>) {
        let Some(handover) = self.phones.handover(id) else {
            return;
        };
        if !handover.questions.is_empty() {
            return;
        }
        let is_sent = match &mut handover.stage {
            _ if handover.moving.is_empty() => false,
            Stage::Preparing {
                cause,
                container,
                sessions,
            } => {
                let cause = *cause;
                let container = core::mem::take(&mut container.0);
                let sessions = core::mem::take(sessions);
                handover.stage = Stage::Requested;
                self.request_handover(id, cause, Transfer(container), sessions, ctx)
            }
            Stage::Accepted {
                container,
                sessions,
            } => {
                let container = Transfer(core::mem::take(&mut container.0));
                let sessions = core::mem::take(sessions);
                handover.stage = Stage::Commanded;
                self.command_handover(id, container, sessions, ctx)
            }
            Stage::Requested | Stage::Commanded => return,
        };
        if is_sent {
            self.wait_for_handover(id, TIMEOUT, ctx);
        } else {
            self.cancel_handover(id, FAILED, ctx);
        }
    }

    /// The next step of a handover may take this long from now on.
    fn wait_for_handover(&mut self, id: AmfUeNgapId, time: Duration, ctx: &mut Ctx<'_, Self>) {
        if let Some(handover) = self.phones.handover(id) {
            let timer = ctx.set_timer(time, Timer::Handover(id));
            ctx.cancel_timer(core::mem::replace(&mut handover.timer, timer));
        }
    }

    /// Preparation, step 9. Returns whether the new gNB was asked.
    fn request_handover(
        &mut self,
        id: AmfUeNgapId,
        cause: Cause,
        container: Transfer,
        sessions: Vec<SessionToTakeOver>,
        ctx: &mut Ctx<'_, Self>,
    ) -> bool {
        let key = self.phones.key_for_next_gnb(id);
        let handover = self.phones.handover(id);
        let target =
            handover.map(|handover| (handover.gnb, handover.new_id, handover.tracking_area));
        let profile = self.phones.profile(id);
        let allowed_slices = self.slices_for_next_gnb(id);
        let limit = self.limit_of(id);
        let restrictions = self.restrictions(id);
        let (Some((security_context, has_new_key)), Some((gnb, new_id, area)), Some(profile)) =
            (key, target, profile)
        else {
            return false;
        };
        let request = HandoverRequest {
            amf_ue_id: new_id,
            handover_type: HandoverType::Within5g,
            cause: Some(cause),
            ue_ambr: limit.unwrap_or(Ambr {
                downlink: NO_LIMIT,
                uplink: NO_LIMIT,
            }),
            security_capabilities: (&profile.capability).into(),
            security_context,
            has_new_key,
            nas: None,
            sessions,
            allowed_slices,
            container,
            restrictions,
            guami: self.config.guami,
            assistance: self.assistance(self.phones.guti(id), area),
            reports: self.wanted_reports(),
        };
        if let Some(handover) = self.phones.handover(id) {
            handover.limit = limit;
        }
        send_ngap(gnb, &request.into(), ctx)
    }

    /// Preparation, steps 10 and 11: the new gNB waits for the phone. The SMFs are told about its
    /// tunnels.
    pub(crate) fn handover_accepted(
        &mut self,
        gnb: NodeId,
        answer: HandoverRequestAcknowledge,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let (new_id, ran_id) = (answer.amf_ue_id, answer.ran_ue_id);
        let Some((id, supi)) = self.asked_for(gnb, new_id) else {
            // If the handover is over, the gNB learns now that nobody comes.
            self.identify(gnb, new_id, ran_id, ctx);
            return ctx.emit(|| Event::Ignored);
        };
        // The gNB gives a number again only if it has forgotten the phone that had it.
        self.forget_named(gnb, None, Some(ran_id), ctx);
        let Some(handover) = self.phones.handover(id) else {
            return;
        };
        let connection = Connection {
            gnb,
            ran_id,
            tracking_area: handover.tracking_area,
        };
        handover.stage = Stage::Accepted {
            container: answer.container,
            sessions: Vec::new(),
        };
        let admits = |session| {
            let mut admitted = answer.admitted.iter().flatten();
            admitted.any(|item| item.session == session)
        };
        handover.taken.retain(|(session, _)| admits(*session));
        let asked_for = handover.moving.clone();
        self.phones.expect(new_id, connection);
        let mut questions = Vec::new();
        for session in asked_for {
            let transfer_of = |list: &Option<Vec<SessionItem>>| {
                let item = list.iter().flatten().find(|item| item.session == session);
                item.map(|item| item.transfer.clone())
            };
            let accepted = transfer_of(&answer.admitted).map(FromGnb::HandoverAccepted);
            let said = accepted
                .or_else(|| transfer_of(&answer.failed).map(FromGnb::HandoverRefused))
                .or_else(|| {
                    let cause = FAILED;
                    let failure = SetupFailureTransfer {
                        cause,
                        diagnostics: None,
                    };
                    failure.encode().ok().map(FromGnb::HandoverRefused)
                });
            let state = HandoverState::Prepared;
            let question = self.report_handover(supi, session, state, said, ctx);
            match (question, self.phones.handover(id)) {
                (Some(question), _) => questions.push(question),
                // The session ended since.
                (None, Some(handover)) => handover.stays(session, None),
                (None, None) => {}
            }
        }
        if let Some(handover) = self.phones.handover(id) {
            handover.questions = questions;
        }
        self.wait_for_handover(id, SMF_TIMEOUT, ctx);
        self.go_on(id, ctx);
    }

    /// The phone that this gNB was asked to take with this number, if it has not answered yet.
    fn asked_for(&mut self, gnb: NodeId, new_id: AmfUeNgapId) -> Option<(AmfUeNgapId, Supi)> {
        let id = self.phones.moves_to(new_id)?;
        let handover = self.phones.handover(id)?;
        if handover.gnb != gnb || handover.stage != Stage::Requested {
            return None;
        }
        Some((id, self.phones.supi(id)?))
    }

    /// Preparation, step 10, if the new gNB does not take the phone (TS 38.413 §8.4.2.3).
    pub(crate) fn handover_refused(
        &mut self,
        gnb: NodeId,
        failure: &HandoverFailure,
        ctx: &mut Ctx<'_, Self>,
    ) {
        match self.asked_for(gnb, failure.amf_ue_id) {
            Some((id, _)) => self.cancel_handover(id, failure.cause.unwrap_or(FAILED), ctx),
            None => ctx.emit(|| Event::Ignored),
        }
    }

    /// Execution, step 1. Returns whether the old gNB was told.
    fn command_handover(
        &mut self,
        id: AmfUeNgapId,
        container: Transfer,
        moving: Vec<SessionItem>,
        ctx: &mut Ctx<'_, Self>,
    ) -> bool {
        let connection = self.phones.connection(id);
        let (Some(connection), Some(handover)) = (connection, self.phones.handover(id)) else {
            return false;
        };
        let staying = core::mem::take(&mut handover.staying);
        let diagnostics = handover.ignored.take();
        let command = HandoverCommand {
            amf_ue_id: id,
            ran_ue_id: connection.ran_id,
            handover_type: HandoverType::Within5g,
            moving: Some(moving),
            released: (!staying.is_empty()).then_some(staying),
            container,
            diagnostics,
        };
        send_ngap(connection.gnb, &command.into(), ctx)
    }

    /// Execution, step 2: the new gNB learns how far the old one got with the packets of the phone.
    pub(crate) fn pass_status_on(
        &mut self,
        id: AmfUeNgapId,
        status: BearerStatus,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let handover = self.phones.handover(id);
        let commanded = handover.filter(|handover| handover.stage == Stage::Commanded);
        let new_id = commanded.map(|handover| handover.new_id);
        let there = new_id.and_then(|new_id| Some((new_id, self.phones.connection(new_id)?)));
        let Some((new_id, connection)) = there else {
            return ctx.emit(|| Event::Ignored);
        };
        let transfer = DownlinkRanStatusTransfer {
            amf_ue_id: new_id,
            ran_ue_id: connection.ran_id,
            status,
        };
        send_ngap(connection.gnb, &transfer.into(), ctx);
    }

    /// Execution, steps 5 to 14: the phone is at the new gNB, where it had the number `new_id` so
    /// far only for the two of them.
    pub(crate) fn phone_arrived(
        &mut self,
        new_id: AmfUeNgapId,
        notify: &HandoverNotify,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let id = self.phones.moves_to(new_id);
        let handover = id.and_then(|id| self.phones.handover(id));
        let is_commanded = handover.is_some_and(|handover| handover.stage == Stage::Commanded);
        let Some((id, supi)) = id
            .filter(|_| is_commanded)
            .and_then(|id| Some((id, self.phones.supi(id)?)))
        else {
            return ctx.emit(|| Event::Ignored);
        };
        let Some(mut handover) = self.phones.end_handover(id) else {
            return;
        };
        ctx.cancel_timer(handover.timer);
        let area = notify.location.as_ref().map(|location| location.tai);
        let left = self
            .phones
            .move_connection(id, new_id, area, &handover.moving);
        let gnb = handover.gnb;
        ctx.emit(|| Event::HandedOver {
            phone: id,
            new_number: new_id,
            gnb,
        });
        for (session, owner) in handover.taken {
            let has_ended = !self.sessions.is_current(supi, session, owner);
            if has_ended || !handover.moving.contains(&session) {
                self.release_what_did_not_move(new_id, session, ctx);
            }
            if has_ended {
                handover.moving.retain(|other| *other != session);
            }
        }
        for session in handover.moving {
            self.report_handover(supi, session, HandoverState::Completed, None, ctx);
        }
        for session in left {
            self.change_user_plane(supi, session, UserPlaneState::Deactivated, ctx);
        }
        self.release_later(id, ctx);
        self.follow_slice_change(new_id, ctx);
        if let Some(told) = self.phones.told_limit(new_id) {
            *told = ToldLimit::new(handover.limit);
        }
        self.resume_deliveries(new_id, ctx);
    }

    /// The new gNB took a session that its SMF did not move, or that has ended since. It lets go of
    /// it, unless the SMF already has that done.
    fn release_what_did_not_move(
        &mut self,
        id: AmfUeNgapId,
        session: PduSessionId,
        ctx: &mut Ctx<'_, Self>,
    ) {
        if self.phones.holds_release(id, session) {
            return;
        }
        if let Some(radio) = self.phones.radio(id) {
            radio.is_at_gnb(session);
        }
        self.release_at_gnb(id, session, ctx);
    }

    /// Execution, steps 6a and 14a: lets the old gNB forget the phone once the last packets have had
    /// time to get there. What a gNB still forwards after that is up to it.
    fn release_later(&mut self, id: AmfUeNgapId, ctx: &mut Ctx<'_, Self>) {
        let cause = Cause::RadioNetwork(CauseRadioNetwork::SuccessfulHandover);
        self.phones.let_go(id, cause);
        let timer = ctx.set_timer(TIME_TO_FORWARD, Timer::Release(id));
        if let Some(old) = self.phones.set_deadline(id, Some(timer)) {
            ctx.cancel_timer(old);
        }
    }

    /// The old gNB does not want the phone to move any more (TS 38.413 §8.4.5).
    pub(crate) fn handover_cancelled(
        &mut self,
        from: NodeId,
        cancel: &HandoverCancel,
        ignored: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let id = cancel.amf_ue_id;
        if !self.identify(from, id, cancel.ran_ue_id, ctx) {
            return;
        }
        if self.phones.handover(id).is_some() {
            let cause = Cause::RadioNetwork(CauseRadioNetwork::HandoverCancelled);
            self.drop_handover(id, cause, ctx);
            self.resume_deliveries(id, ctx);
        }
        if let Some(connection) = self.phones.connection(id) {
            let answer = HandoverCancelAcknowledge {
                amf_ue_id: id,
                ran_ue_id: connection.ran_id,
                diagnostics: ignored,
            };
            send_ngap(connection.gnb, &answer.into(), ctx);
        }
    }

    /// Somebody did not answer in time. Without an answer of an SMF, the phone moves without the
    /// session (TS 23.502 §4.9.1.3.2, steps 8 and 12).
    pub(crate) fn handover_expired(&mut self, id: AmfUeNgapId, ctx: &mut Ctx<'_, Self>) {
        let supi = self.phones.supi(id);
        let handover = self.phones.handover(id);
        let (Some(supi), Some(handover)) = (supi, handover) else {
            return self.switch_expired(id, ctx);
        };
        if handover.questions.is_empty() {
            return self.cancel_handover(id, FAILED, ctx);
        }
        handover.questions.clear();
        let mut late = handover.moving.clone();
        late.retain(|session| handover.waits_for_smf(*session));
        for session in &late {
            handover.stays(*session, None);
        }
        for session in late {
            self.report_handover(supi, session, HandoverState::Cancelled, None, ctx);
        }
        self.go_on(id, ctx);
    }

    /// One of the two connections ends, and with it the handover.
    pub(crate) fn connection_ends(
        &mut self,
        id: AmfUeNgapId,
        cause: Cause,
        ctx: &mut Ctx<'_, Self>,
    ) {
        self.stop_slice_change(id, ctx);
        self.end_switch(id, ctx);
        if let Some(old) = self.phones.moves_to(id) {
            self.phones.forget_target(id);
            self.cancel_handover(old, cause, ctx);
        } else if self.phones.handover(id).is_some() {
            self.drop_handover(id, cause, ctx);
        }
    }

    /// The phone stays at the old gNB, which is told so.
    pub(crate) fn cancel_handover(
        &mut self,
        id: AmfUeNgapId,
        cause: Cause,
        ctx: &mut Ctx<'_, Self>,
    ) {
        self.stop_handover(id, cause, ctx);
        self.resume_deliveries(id, ctx);
    }

    /// The same, but what waited for the end of the handover still waits.
    pub(crate) fn stop_handover(&mut self, id: AmfUeNgapId, cause: Cause, ctx: &mut Ctx<'_, Self>) {
        let handover = self.drop_handover(id, cause, ctx);
        // Otherwise the old gNB does not wait for an answer any more.
        if let Some(handover) = handover.filter(|handover| handover.stage != Stage::Commanded) {
            self.refuse_handover(id, cause, handover.ignored, ctx);
        }
    }

    /// Takes back what was prepared.
    fn drop_handover(
        &mut self,
        id: AmfUeNgapId,
        cause: Cause,
        ctx: &mut Ctx<'_, Self>,
    ) -> Option<Handover> {
        let new_id = self.phones.handover(id).map(|handover| handover.new_id);
        // If the new connection is ending, it does not have to be released.
        let is_moving = new_id.is_some_and(|new_id| self.phones.moves_to(new_id).is_some());
        let mut handover = self.phones.end_handover(id)?;
        ctx.cancel_timer(handover.timer);
        ctx.emit(|| Event::HandoverFailed { phone: id, cause });
        if let Some(supi) = self.phones.supi(id) {
            for session in core::mem::take(&mut handover.moving) {
                self.report_handover(supi, session, HandoverState::Cancelled, None, ctx);
            }
        }
        // Otherwise the new gNB has not answered yet. It learns then that nobody comes.
        if is_moving && self.phones.connection(handover.new_id).is_some() {
            self.release(handover.new_id, cause, ctx);
        }
        Some(handover)
    }

    fn refuse_handover(
        &self,
        id: AmfUeNgapId,
        cause: Cause,
        diagnostics: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(connection) = self.phones.connection(id) else {
            return;
        };
        let failure = HandoverPreparationFailure {
            amf_ue_id: id,
            ran_ue_id: connection.ran_id,
            cause: Some(cause),
            diagnostics,
        };
        send_ngap(connection.gnb, &failure.into(), ctx);
    }

    /// Sends what waited for the end of a handover. If the phone updates its registration meanwhile,
    /// it waits for that too.
    pub(crate) fn resume_deliveries(&mut self, id: AmfUeNgapId, ctx: &mut Ctx<'_, Self>) {
        self.repeat_not_delivered(id, ctx);
        if self.phones.is_updating(id) {
            // This is only for the gNB, so it does not wait.
            self.release_lost_sessions(id, ctx);
            self.update_limit(id, ctx);
            return;
        }
        let held = self.phones.take_held(id);
        self.deliver_held(held, ctx);
        self.release_lost_sessions(id, ctx);
        self.update_slices(id, ctx);
        self.update_limit(id, ctx);
        self.renew_keys_if_needed(id, ctx);
    }

    /// A gNB could not give a message to a phone because that went to another gNB. It gets it there
    /// (TS 24.501 §5.4.1.3.7, §5.4.2.7 and others).
    pub(crate) fn not_delivered(
        &mut self,
        gnb: NodeId,
        message: NasNonDeliveryIndication,
        ignored: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let (id, ran_id) = (message.amf_ue_id, message.ran_ue_id);
        // The new gNB can be faster than the old one, and has the phone already. Only a gNB that had it may
        // still say something about it.
        let new_id = self.phones.moved_to(id);
        let has_left = (self.phones).has_left(new_id.unwrap_or(id), (gnb, ran_id), ctx.now());
        if !has_left && !self.identify(gnb, id, ran_id, ctx) {
            return;
        }
        report_ignored(gnb, id, ran_id, ignored, ctx);
        let has_moved = has_left || new_id.is_some();
        let id = new_id.unwrap_or(id);
        // For any other reason, the phone gets nothing more, or the AMF sends it again in time.
        let nas = message.nas.filter(|_| is_handover(message.cause));
        self.drop_not_delivered(id, ctx);
        let is_held = nas.is_some_and(|nas| self.phones.hold_not_delivered(id, nas, ctx.now()));
        if !is_held {
            ctx.emit(|| Event::NotRepeated(id));
        } else if has_moved
            && self.phones.handover(id).is_none()
            && self.phones.path_switch(id).is_none()
        {
            self.repeat_not_delivered(id, ctx);
        }
    }

    /// Each message gets a new count (TS 24.501 §4.4.3.1). The phone may have a later one already. While it changes its
    /// keys, it reads nothing with the old ones, and what these protected before is not worth waiting for the new ones.
    fn repeat_not_delivered(&mut self, id: AmfUeNgapId, ctx: &mut Ctx<'_, Self>) {
        self.drop_not_delivered(id, ctx);
        let is_changing_keys = self.phones.is_changing_keys(id);
        for message in self.phones.take_not_delivered(id) {
            let message = message.filter(|_| !is_changing_keys);
            let nas = message.and_then(|message| self.protect(id, message, ctx));
            let Some(nas) = nas else {
                ctx.emit(|| Event::NotRepeated(id));
                continue;
            };
            self.phones.sent_a_copy(id);
            self.send_nas(id, nas, ctx);
        }
    }

    /// Forgets what waited too long for the phone to move, and says so.
    pub(crate) fn drop_not_delivered(&mut self, id: AmfUeNgapId, ctx: &mut Ctx<'_, Self>) {
        for _ in 0..self.phones.drop_not_delivered(id, ctx.now()) {
            ctx.emit(|| Event::NotRepeated(id));
        }
    }

    /// A phone starts something else, so it does not move. What waited for the end of the handover
    /// is sent before. Only its slices and new keys follow after the answer to the phone, which can
    /// have them already.
    pub(crate) fn stop_moving(&mut self, id: AmfUeNgapId, ctx: &mut Ctx<'_, Self>) {
        if self.phones.handover(id).is_some() {
            self.stop_handover(id, NOT_NOW, ctx);
            self.repeat_not_delivered(id, ctx);
            let held = self.phones.take_held(id);
            self.deliver_now(id, held, ctx);
            self.release_lost_sessions(id, ctx);
            self.update_limit(id, ctx);
        }
    }
}

/// Whether a gNB says that a phone goes to another one of this network (TS 38.413 §8.6.4.2).
const fn is_handover(cause: Option<Cause>) -> bool {
    matches!(
        cause,
        Some(Cause::RadioNetwork(
            CauseRadioNetwork::NgIntraSystemHandoverTriggered
                | CauseRadioNetwork::XnHandoverTriggered
        ))
    )
}
