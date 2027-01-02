//! Sends phones to other gNBs and takes theirs, through the AMF (TS 38.413 §8.4,
//! TS 23.502 §4.9.1.3). What is different over Xn is in [`xn_handover`](crate::xn_handover).
//!
//! The phone says which gNB it hears better. Its gNB asks the AMF to have that one take it over,
//! and tells the phone to go once it may.

use alloc::{collections::VecDeque, vec, vec::Vec};
use core::time::Duration;

use rusty_core_codec::{
    ngap::{
        AmfUeNgapId, Cause, CauseMisc, CauseProtocol, CauseRadioNetwork, CellIdentity, CellSize,
        CriticalityDiagnostics, FlowToMove, GlobalCell, HandoverAcceptedTransfer, HandoverCancel,
        HandoverCancelAcknowledge, HandoverCommand, HandoverFailure, HandoverNotify,
        HandoverPreparationFailure, HandoverRequest, HandoverRequestAcknowledge, HandoverRequired,
        HandoverRequiredTransfer, HandoverTarget, HandoverType, NasPdu, RanUeNgapId, SessionItem,
        SessionToMove, SetupRequestTransfer, SourceContainer, TargetContainer, VisitedCell,
    },
    rrc,
    xnap::{self, CauseRadioNetwork as SecondCause, UeXnapId},
};
use rusty_core_crypto::key::{KGnb, MacI, exposed};
use rusty_core_node::{NodeId, Time, TimerId};
use rusty_core_types::{PduSessionId, collections::BTreeMap};
use serde::{Deserialize, Serialize};

use crate::{
    CELL, Ctx, Downlink, Event, Gnb, HandoverCause, HandoverPath, Message, Neighbor, ReleaseReason,
    Timer, WhyNoHandover,
    admission::NO_ROOM,
    connections::{Connection, Lost},
    context::{Context, key_from},
    n2::WRONG_STATE,
    sessions::{failure, listed},
    user_plane::Link,
    xn_handover::{AskedAgain, FromXn, OnXn},
};

/// `TNGRELOCprep`: how long the AMF may take to have the other gNB ready. TS 38.413 leaves the
/// value to us. Our AMF waits longer.
const PREPARATION_TIMEOUT: Duration = Duration::from_secs(5);
/// `TNGRELOCoverall`: how long the phone may then take to arrive there. The value is our choice.
const OVERALL_TIMEOUT: Duration = Duration::from_secs(5);
/// `TXnRELOCoverall`, the same over Xn. Our choice too. It leaves the other gNB time to ask the AMF
/// several times to switch the path.
const OVERALL_TIMEOUT_ON_XN: Duration = Duration::from_secs(10);
/// How long the gNB waits for a phone that another one sends. Our choice: more than the two
/// others together, so that the old gNB is the one that decides.
const ARRIVAL_TIMEOUT: Duration = Duration::from_secs(15);
/// How long the gNB waits before it asks the same gNB again to take a phone that had to stay. Our
/// choice: the phone says at each measurement that it hears another gNB better.
///
/// The cause does not say whether another try helps, so the gNB does not give up. It waits twice as
/// long after each failure, up to [`LONGEST_PAUSE`].
const PAUSE: Duration = Duration::from_secs(1);
const LONGEST_PAUSE: Duration = Duration::from_secs(60);
/// The gNB cannot take a phone, and no other cause says why.
const FAILED: Cause =
    Cause::RadioNetwork(CauseRadioNetwork::HoFailureInTarget5gcNgranNodeOrTargetSystem);
/// The most cells that a history can have (TS 38.413 §9.3.1.95).
const MAX_HISTORY: usize = 16;

/// The phones that go to other gNBs or come from there.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Handovers {
    leaving: BTreeMap<RanUeNgapId, Leaving>,
    /// The phones that are on their way here, by the identity that they show when they arrive.
    coming: BTreeMap<u16, Coming>,
    last_identity: u16,
    /// The phones for which another gNB was asked over Xn, by the number of each try.
    pub(crate) asked: BTreeMap<UeXnapId, RanUeNgapId>,
    pub(crate) last_source_id: u32,
    /// The phones that come over Xn, until the AMF has switched the path.
    pub(crate) from_xn: BTreeMap<RanUeNgapId, FromXn>,
    /// The phones about which the AMF may answer again, because it was asked several times.
    #[serde(default)]
    pub(crate) asked_again: BTreeMap<RanUeNgapId, AskedAgain>,
    /// The tries of other gNBs of which this one heard lately, and when, the latest last.
    pub(crate) tries_of_others: BTreeMap<NodeId, VecDeque<(UeXnapId, Time)>>,
    /// What other gNBs have to know about each phone, if there are any on Xn.
    pub(crate) contexts: BTreeMap<RanUeNgapId, Context>,
    /// Where phones were that came from another gNB or are on their way, the latest cell first.
    pub(crate) histories: BTreeMap<RanUeNgapId, Vec<VisitedCell>>,
    /// The gNBs to which phones could not go.
    refusals: Refusals,
}

/// A phone that is on its way here.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Coming {
    id: RanUeNgapId,
    /// What it says if it has the right key.
    #[serde(with = "exposed")]
    code: MacI,
}

/// The gNBs that phones could not use, which are not asked again at once.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Refusals(BTreeMap<RanUeNgapId, BTreeMap<NodeId, Refusal>>);

impl Refusals {
    /// The phone could not use this gNB.
    pub(crate) fn note(&mut self, id: RanUeNgapId, gnb: NodeId, now: Time) {
        let refusals = self.0.entry(id).or_default();
        let times = refusals.get(&gnb).map_or(0, |refusal| refusal.times);
        let pause = PAUSE.saturating_mul(2_u32.saturating_pow(times));
        let refusal = Refusal {
            times: times.saturating_add(1),
            until: now.after(pause.min(LONGEST_PAUSE)),
        };
        refusals.insert(gnb, refusal);
    }

    /// Whether it is too early to ask this gNB again.
    pub(crate) fn has_to_wait(&self, id: RanUeNgapId, gnb: NodeId, now: Time) -> bool {
        let refusal = self.0.get(&id).and_then(|gnbs| gnbs.get(&gnb));
        refusal.is_some_and(|refusal| now < refusal.until)
    }

    /// The phone uses this gNB.
    pub(crate) fn end(&mut self, id: RanUeNgapId, gnb: NodeId) {
        if let Some(gnbs) = self.0.get_mut(&id) {
            gnbs.remove(&gnb);
            if gnbs.is_empty() {
                self.0.remove(&id);
            }
        }
    }

    pub(crate) fn forget(&mut self, id: RanUeNgapId) {
        self.0.remove(&id);
    }
}

/// A phone could not use a certain gNB.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct Refusal {
    /// How often in a row.
    times: u32,
    /// When it may ask again.
    until: Time,
}

/// A phone that is about to go to another gNB, or has left.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct Leaving {
    /// How long this stage may last.
    timer: TimerId,
    stage: Stage,
    /// If the other gNB was asked over Xn, and not through the AMF.
    xn: Option<OnXn>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Stage {
    /// This gNB was asked, or the AMF to have it ready.
    Preparing(NodeId),
    /// The phone was told to go.
    Left,
    /// Only through the AMF: it was told that the phone stays, and may not know it yet. What it
    /// says about the handover until then is of no use (§8.4.1.3).
    Cancelled,
}

impl Handovers {
    /// Gives no number again that was given before a restart.
    pub(crate) const fn count_on_from(&mut self, before: &Self) {
        self.last_source_id = before.last_source_id;
        self.last_identity = before.last_identity;
    }

    /// How many phones are on their way.
    pub(crate) fn coming(&self) -> usize {
        self.coming.len()
    }

    /// Whether every identity belongs to a phone on its way.
    pub(crate) fn is_full(&self) -> bool {
        self.coming.len() > usize::from(u16::MAX)
    }

    /// An identity that no other phone on its way has. There must be one.
    fn new_identity(&mut self) -> u16 {
        loop {
            self.last_identity = self.last_identity.wrapping_add(1);
            if !self.coming.contains_key(&self.last_identity) {
                return self.last_identity;
            }
        }
    }

    /// Lets a phone come that has this key, and returns the identity that it has to show. The gNB
    /// must not expect it already: to look for that here would take long if many are on their way.
    pub(crate) fn expect_key(&mut self, id: RanUeNgapId, key: &KGnb) -> u16 {
        let identity = self.new_identity();
        let code = rrc::arrival_code(key);
        self.coming.insert(identity, Coming { id, code });
        identity
    }

    /// Whether the phone was sent to another gNB.
    pub(crate) fn has_left(&self, id: RanUeNgapId) -> bool {
        self.stage(id) == Some(Stage::Left)
    }

    /// Whether the phone goes to another gNB, or gets ready for that.
    pub(crate) fn is_under_way(&self, id: RanUeNgapId) -> bool {
        matches!(self.stage(id), Some(Stage::Preparing(_) | Stage::Left))
    }

    pub(crate) fn stage(&self, id: RanUeNgapId) -> Option<Stage> {
        self.leaving.get(&id).map(|leaving| leaving.stage)
    }

    /// The other gNB, if it was asked over Xn.
    pub(crate) fn on_xn(&self, id: RanUeNgapId) -> Option<OnXn> {
        self.leaving.get(&id)?.xn
    }

    /// Whether the core hears of a handover that is being prepared, so that what it wants changed can
    /// wait for the end of that.
    pub(crate) fn is_preparing_on_n2(&self, id: RanUeNgapId) -> bool {
        matches!(self.stage_on_n2(id), Some(Stage::Preparing(_)))
    }

    /// What the core is told if it wants something for a phone that has left or is about to.
    pub(crate) fn why_away(&self, id: RanUeNgapId) -> CauseRadioNetwork {
        if self.on_xn(id).is_some() {
            CauseRadioNetwork::XnHandoverTriggered
        } else {
            CauseRadioNetwork::NgIntraSystemHandoverTriggered
        }
    }

    /// How far a handover through the AMF is.
    fn stage_on_n2(&self, id: RanUeNgapId) -> Option<Stage> {
        self.stage(id).filter(|_| self.on_xn(id).is_none())
    }

    /// Starts the next stage of a phone that is about to go or has to stay.
    pub(crate) fn enter(&mut self, id: RanUeNgapId, stage: Stage, ctx: &mut Ctx<'_>) {
        self.go_on(id, stage, self.on_xn(id), ctx);
    }

    /// Another gNB was asked over Xn.
    pub(crate) fn ask(&mut self, id: RanUeNgapId, xn: OnXn, ctx: &mut Ctx<'_>) {
        self.asked.insert(xn.source_id, id);
        self.go_on(id, Stage::Preparing(xn.to), Some(xn), ctx);
    }

    fn go_on(&mut self, id: RanUeNgapId, stage: Stage, xn: Option<OnXn>, ctx: &mut Ctx<'_>) {
        let duration = match stage {
            // The answer to a cancellation takes no longer, unless it is lost.
            Stage::Preparing(_) | Stage::Cancelled => PREPARATION_TIMEOUT,
            Stage::Left if xn.is_some() => OVERALL_TIMEOUT_ON_XN,
            Stage::Left => OVERALL_TIMEOUT,
        };
        let timer = ctx.set_timer(duration, Timer::Handover(id));
        if let Some(before) = self.leaving.insert(id, Leaving { timer, stage, xn }) {
            ctx.cancel_timer(before.timer);
        }
    }

    /// The other gNB gave the phone this number.
    pub(crate) fn note_target_id(&mut self, id: RanUeNgapId, target_id: UeXnapId) {
        let leaving = self.leaving.get_mut(&id);
        if let Some(xn) = leaving.and_then(|leaving| leaving.xn.as_mut()) {
            xn.target_id = Some(target_id);
        }
    }

    /// The phone does not go anywhere now. Returns the gNB that has to be told, if it was asked
    /// over Xn.
    pub(crate) fn end(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) -> Option<OnXn> {
        let leaving = self.leaving.remove(&id)?;
        ctx.cancel_timer(leaving.timer);
        let xn = leaving.xn?;
        self.asked.remove(&xn.source_id);
        Some(xn)
    }

    /// Whether the gNB waits for the phone, which is still at another one.
    pub(crate) fn is_coming(&self, id: RanUeNgapId) -> bool {
        self.coming.values().any(|coming| coming.id == id)
    }

    /// Whether a phone on its way has this identity, and says what only that one can say.
    fn is_expected(&self, identity: u16, code: [u8; 4]) -> bool {
        let coming = self.coming.get(&identity);
        coming.is_some_and(|coming| coming.code == MacI::from_bytes(code))
    }

    /// Whether the phone was not there yet. It is not expected any more.
    pub(crate) fn stop_expecting(&mut self, id: RanUeNgapId) -> bool {
        let expected = self.coming.len();
        self.coming.retain(|_, coming| coming.id != id);
        self.coming.len() < expected
    }

    /// Forgets a phone that is gone from here.
    pub(crate) fn forget(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) {
        if let Some(xn) = self.end(id, ctx) {
            xn.cancel(xnap::CauseRadioNetwork::ProcedureCancelled, ctx);
        }
        self.stop_expecting(id);
        self.end_switch(id, ctx);
        self.asked_again.remove(&id);
        self.contexts.remove(&id);
        self.histories.remove(&id);
        self.refusals.forget(id);
    }
}

/// Why the gNB itself stops the preparation of a handover.
#[derive(Clone, Copy)]
pub(crate) enum Stop {
    /// Nobody answered in time.
    NoAnswer,
    /// The other gNB sent something that the phone cannot get.
    Unreadable,
    /// The core changes a session.
    SessionsChange,
}

impl Stop {
    const fn on_n2(self) -> Cause {
        Cause::RadioNetwork(match self {
            Self::NoAnswer => CauseRadioNetwork::TngRelocPrepExpiry,
            Self::Unreadable => return Cause::Protocol(CauseProtocol::SemanticError),
            Self::SessionsChange => CauseRadioNetwork::HandoverCancelled,
        })
    }

    const fn on_xn(self) -> xnap::CauseRadioNetwork {
        match self {
            Self::NoAnswer => xnap::CauseRadioNetwork::TxnRelocPrepExpiry,
            Self::Unreadable => xnap::CauseRadioNetwork::Unspecified,
            Self::SessionsChange => xnap::CauseRadioNetwork::ProcedureCancelled,
        }
    }
}

/// Why a phone goes to another gNB.
#[derive(Clone, Copy)]
pub(crate) enum Reason {
    /// The phone hears it better.
    Radio,
    /// The operator says so.
    Operator,
}

impl Reason {
    /// The cause of TS 38.413 §9.3.1.2.
    const fn on_n2(self) -> Cause {
        match self {
            Self::Radio => Cause::RadioNetwork(CauseRadioNetwork::HandoverDesirableForRadioReason),
            Self::Operator => Cause::Misc(CauseMisc::OmIntervention),
        }
    }

    /// The cause of TS 38.423 §9.2.3.2.
    pub(crate) const fn on_xn(self) -> xnap::Cause {
        match self {
            Self::Radio => {
                xnap::Cause::RadioNetwork(xnap::CauseRadioNetwork::HandoverDesirableForRadioReasons)
            }
            Self::Operator => xnap::Cause::Misc(xnap::CauseMisc::OmIntervention),
        }
    }
}

/// A request that cannot be sent, because it says too much or the gNB does not know enough.
struct Impossible;

impl Gnb {
    /// A phone hears another gNB better, which it says again as long as that is so. Asks that one
    /// to take the phone over if the two are connected, or else the AMF (§8.4.1.2), unless a
    /// handover is under way or has just failed.
    ///
    /// The request has to name a session, so a phone without one stays.
    pub(crate) fn hears_better(&mut self, phone: NodeId, to: NodeId, ctx: &mut Ctx<'_>) {
        let connection = self.connections.of_phone(phone);
        let Some(connection) = connection.filter(|it| it.amf_id.is_some()) else {
            if connection.is_none() {
                ctx.send(phone, Message::Downlink(Downlink::NoConnection));
            }
            ctx.emit(|| Event::Unexpected { from: phone });
            return;
        };
        // A phone that rests goes by itself. It said this before it knew.
        if self.rests.has(connection.ran_id) {
            return;
        }
        let refusals = &self.handovers.refusals;
        if !refusals.has_to_wait(connection.ran_id, to, ctx.now()) {
            // If it cannot go, it stays, and says it again.
            self.hand_over(phone, to, Reason::Radio, ctx)
                .unwrap_or_default();
        }
    }

    /// Has another gNB take over a phone, for whatever reason.
    pub(crate) fn hand_over(
        &mut self,
        phone: NodeId,
        to: NodeId,
        reason: Reason,
        ctx: &mut Ctx<'_>,
    ) -> Result<(), WhyNoHandover> {
        let connection = self.connections.of_phone(phone);
        let connection = connection.and_then(|it| Some((it, it.amf_id?)));
        let (connection, amf_ue_id) = connection.ok_or(WhyNoHandover::NoConnection)?;
        let ran_ue_id = connection.ran_id;
        if to == ctx.node() {
            return Err(WhyNoHandover::AlreadyThere);
        }
        if !self.config.neighbors.contains_key(&to) {
            return Err(WhyNoHandover::NotNeighbor);
        }
        if self.handovers.stage(ran_ue_id).is_some()
            || self.handovers.is_from_xn(ran_ue_id)
            || self.handovers.can_be_claimed(ran_ue_id, ctx.now())
        {
            return Err(WhyNoHandover::Busy);
        }
        // The request has to name a session.
        if self.sessions.of(ran_ue_id).next().is_none() {
            return Err(WhyNoHandover::NoSession);
        }
        if self.stop_asking(ran_ue_id, SecondCause::MnMobility, ctx) {
            self.go_on(ran_ue_id, ctx);
        }
        let mut path = HandoverPath::Xn;
        if !self.ask_over_xn(connection, to, reason, ctx) {
            path = HandoverPath::N2;
            let neighbor = self.config.neighbors.get(&to);
            let neighbor = neighbor.ok_or(WhyNoHandover::NotNeighbor)?;
            let request =
                self.handover_request(connection, amf_ue_id, neighbor, (reason, ctx.now()));
            if !request.is_ok_and(|request| self.send_n2(request, ctx)) {
                return Err(WhyNoHandover::NotSent);
            }
            let stage = Stage::Preparing(to);
            self.handovers.enter(ran_ue_id, stage, ctx);
        }
        ctx.emit(|| Event::HandoverRequested { phone, to, path });
        Ok(())
    }

    fn handover_request(
        &self,
        connection: Connection,
        amf_ue_id: AmfUeNgapId,
        neighbor: &Neighbor,
        (reason, now): (Reason, Time),
    ) -> Result<HandoverRequired, Impossible> {
        let ran_ue_id = connection.ran_id;
        let transfer = HandoverRequiredTransfer {
            has_direct_path: false,
        };
        let transfer = transfer.encode().map_err(|_| Impossible)?;
        let sessions = self.sessions.of(ran_ue_id).map(|(session, _)| SessionItem {
            session,
            transfer: transfer.clone(),
        });
        // The gNB does not reach the other one, or else the handover would go over Xn. So packets that
        // still come here have to go through the UPF.
        let to_move = self.sessions.of(ran_ue_id).map(|(session, data)| {
            let flows = data.flows.iter().map(|flow| FlowToMove {
                id: flow.id,
                is_forwarded: true,
            });
            SessionToMove {
                session,
                flows: flows.collect(),
                bearers: Vec::new(),
            }
        });
        let HandoverTarget { gnb, .. } = neighbor.target();
        let container = SourceContainer {
            rrc: NasPdu(rrc::handover_preparation(connection.can_use_two).to_vec()),
            sessions: to_move.collect(),
            target: GlobalCell {
                plmn: gnb.plmn,
                cell: CellIdentity::new(gnb.gnb, CELL).map_err(|_| Impossible)?,
            },
            history: self.history(connection, now),
        };
        Ok(HandoverRequired {
            amf_ue_id,
            ran_ue_id,
            handover_type: HandoverType::Within5g,
            cause: Some(reason.on_n2()),
            target: neighbor.target(),
            has_direct_path: false,
            sessions: sessions.collect(),
            container: container.encode().map_err(|_| Impossible)?,
        })
    }

    /// The cells where a phone was, with this one in front (TS 38.413 §9.3.1.95).
    pub(crate) fn history(&self, connection: Connection, now: Time) -> Vec<VisitedCell> {
        let location = self.config.location();
        let stay = now.since(connection.since).as_secs();
        let here = VisitedCell {
            cell: GlobalCell {
                plmn: location.cell_plmn,
                cell: location.cell,
            },
            // The model has no sizes.
            size: CellSize::Medium,
            seconds: u16::try_from(stay)
                .unwrap_or(u16::MAX)
                .min(VisitedCell::MAX_SECONDS),
        };
        let before = self.handovers.histories.get(&connection.ran_id);
        let before = before.into_iter().flatten();
        vec![here]
            .into_iter()
            .chain(before.copied())
            .take(MAX_HISTORY)
            .collect()
    }

    /// The other gNB is ready, so the phone goes (§8.4.1.2). After a cancellation, this is
    /// ignored (§8.4.1.3).
    ///
    /// If the gNB does not wait for it, the AMF and the other gNB wait for nothing, for example
    /// because a request came twice. A cancellation ends that, also after the preparation
    /// (§8.4.5.1).
    pub(crate) fn handover_commanded(&mut self, command: &HandoverCommand, ctx: &mut Ctx<'_>) {
        let (amf_ue_id, ran_ue_id) = (command.amf_ue_id, command.ran_ue_id);
        let Some(connection) = self.identify(amf_ue_id, ran_ue_id, ctx) else {
            return;
        };
        let stage = self.handovers.stage_on_n2(ran_ue_id);
        let (Some(Stage::Preparing(to)), Some(phone)) = (stage, connection.phone) else {
            self.unexpected(ctx);
            if connection.phone.is_some() && self.handovers.stage(ran_ue_id).is_none() {
                self.cancel_preparation(connection, Stop::SessionsChange.on_n2(), ctx);
            }
            return;
        };
        let container = TargetContainer::decode(&command.container.0).ok();
        let Some(for_phone) =
            container.and_then(|container| rrc::HandoverCommand::decode(&container.rrc.0))
        else {
            self.cancel_handover(connection, to, Stop::Unreadable, ctx);
            return;
        };
        let moving = command.moving.as_deref().unwrap_or_default();
        self.leave_second_behind(ran_ue_id, SecondCause::MnMobility, ctx);
        self.forward_through_upf(phone, ran_ue_id, moving);
        self.deliver_before_leaving(ran_ue_id, ctx);
        self.handovers.enter(ran_ue_id, Stage::Left, ctx);
        let without = self.stay_behind(ran_ue_id, |id| moving.iter().any(|it| it.session == id));
        let downlink = Downlink::HandOver {
            to,
            command: for_phone,
            without,
        };
        ctx.send(phone, Message::Downlink(downlink));
        ctx.emit(|| Event::PhoneSentAway { phone, to });
    }

    /// The sessions of a phone that do not go to its new gNB.
    pub(crate) fn stay_behind(
        &self,
        id: RanUeNgapId,
        moves: impl Fn(PduSessionId) -> bool,
    ) -> Vec<PduSessionId> {
        let sessions = self.sessions.of(id).map(|(session, _)| session);
        sessions.filter(|session| !moves(*session)).collect()
    }

    /// The phone cannot go, and stays (§8.4.1.3).
    pub(crate) fn handover_refused(
        &mut self,
        failure: &HandoverPreparationFailure,
        ctx: &mut Ctx<'_>,
    ) {
        let connection = self.identify(failure.amf_ue_id, failure.ran_ue_id, ctx);
        let Some(connection) = connection else {
            return;
        };
        if let Some(Stage::Preparing(to)) = self.handovers.stage_on_n2(connection.ran_id) {
            self.handovers.end(connection.ran_id, ctx);
            let cause = failure.cause.map(HandoverCause::N2);
            self.stays(connection, to, cause, ctx);
        } else {
            self.unexpected(ctx);
        }
    }

    /// The AMF knows that the phone stays (§8.4.5.2). What it says from now on is about the next
    /// handover.
    pub(crate) fn cancel_acknowledged(
        &mut self,
        answer: &HandoverCancelAcknowledge,
        ctx: &mut Ctx<'_>,
    ) {
        let connection = self.identify(answer.amf_ue_id, answer.ran_ue_id, ctx);
        let Some(Connection { ran_id, .. }) = connection else {
            return;
        };
        if self.handovers.stage(ran_id) == Some(Stage::Cancelled) {
            self.handovers.end(ran_id, ctx);
        } else {
            self.unexpected(ctx);
        }
    }

    /// The core changes what a phone has while a handover is prepared, which has to stop then
    /// (§8.4.1.2, option 1). The gNB does not wait for the answer of the AMF, because that gets the
    /// cancellation first in any case. If the last handover failed, the next one may work now.
    pub(crate) fn sessions_change(&mut self, connection: Connection, ctx: &mut Ctx<'_>) {
        if let Some(Stage::Preparing(to)) = self.handovers.stage(connection.ran_id) {
            self.cancel_handover(connection, to, Stop::SessionsChange, ctx);
        }
        self.handovers.refusals.forget(connection.ran_id);
    }

    /// The other gNB was not ready in time (§8.4.1.3), the phone did not get there, or a phone that
    /// had to stay may ask again.
    pub(crate) fn handover_expired(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) {
        // The timer of a phone that is gone was cancelled.
        let Some(connection) = self.connections.of_ran_id(id) else {
            return;
        };
        match self.handovers.stage(id) {
            Some(Stage::Preparing(to)) => {
                self.cancel_handover(connection, to, Stop::NoAnswer, ctx);
            }
            Some(Stage::Left) => {
                if let Some(phone) = connection.phone {
                    self.lose(phone, ReleaseReason::HandoverExpired, ctx);
                    // It can still be here, if it did not get the command to go.
                    ctx.send(phone, Message::Downlink(Downlink::Release));
                }
            }
            Some(Stage::Cancelled) | None => {
                self.handovers.leaving.remove(&id);
            }
        }
    }

    /// The phone stays instead of going to this gNB, and whoever was asked is told so.
    pub(crate) fn cancel_handover(
        &mut self,
        connection: Connection,
        to: NodeId,
        why: Stop,
        ctx: &mut Ctx<'_>,
    ) {
        let cause = if self.handovers.on_xn(connection.ran_id).is_some() {
            // There is no answer to that (TS 38.423 §8.2.3).
            if let Some(xn) = self.handovers.end(connection.ran_id, ctx) {
                xn.cancel(why.on_xn(), ctx);
            }
            HandoverCause::Xn(xnap::Cause::RadioNetwork(why.on_xn()))
        } else {
            self.cancel_preparation(connection, why.on_n2(), ctx);
            HandoverCause::N2(why.on_n2())
        };
        self.stays(connection, to, Some(cause), ctx);
    }

    /// Tells the AMF that the phone stays (§8.4.5.2).
    fn cancel_preparation(&mut self, connection: Connection, cause: Cause, ctx: &mut Ctx<'_>) {
        if let Some(amf_ue_id) = connection.amf_id {
            let cancel = HandoverCancel {
                amf_ue_id,
                ran_ue_id: connection.ran_id,
                cause: Some(cause),
            };
            self.send_n2(cancel, ctx);
        }
        self.handovers
            .enter(connection.ran_id, Stage::Cancelled, ctx);
    }

    pub(crate) fn stays(
        &mut self,
        connection: Connection,
        to: NodeId,
        cause: Option<HandoverCause>,
        ctx: &mut Ctx<'_>,
    ) {
        let refusals = &mut self.handovers.refusals;
        refusals.note(connection.ran_id, to, ctx.now());
        if let Some(phone) = connection.phone {
            ctx.emit(|| Event::HandoverFailed { phone, cause });
        }
        self.settle_paths(connection.ran_id, ctx);
    }

    /// Another gNB wants to send a phone here (§8.4.2). This one can take it if at least
    /// one of its sessions works, and not too many others are on their way. If none works, it
    /// gives the cause of the first one.
    pub(crate) fn expect_phone(
        &mut self,
        request: &HandoverRequest,
        ignored: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_>,
    ) {
        let amf_ue_id = request.amf_ue_id;
        let refusal = if self.goodbye.is_some() {
            Some(Cause::Misc(CauseMisc::OmIntervention))
        } else if !self.takes_phones() {
            Some(WRONG_STATE)
        } else if self.handovers.is_full() {
            Some(NO_ROOM)
        } else if self.connections.of_amf_id(amf_ue_id).is_some() {
            // No two phones have the same number there (§10.6).
            let cause = CauseRadioNetwork::InconsistentRemoteUeNgapId;
            Some(Cause::RadioNetwork(cause))
        } else if !self.finds_room(ctx) {
            Some(NO_ROOM)
        } else {
            None
        };
        let (None, Some(here)) = (refusal, self.config.cell.as_target()) else {
            let cause = refusal.unwrap_or(FAILED);
            self.refuse_phone(amf_ue_id, cause, ignored, ctx);
            return;
        };
        let ran_ue_id = self.connections.reserve();
        // A container that this gNB cannot read has nothing that it needs.
        let source = SourceContainer::decode(&request.container.0).ok();
        let to_move = source.as_ref().map(|source| &source.sessions[..]);
        (self.connections.in_slices).set(ran_ue_id, request.slice_rates.as_ref());
        let (admitted, failed, why) =
            self.take_over(ran_ue_id, request, to_move.unwrap_or_default(), ctx);
        if admitted.is_empty() {
            self.connections.in_slices.forget(ran_ue_id);
            self.refuse_phone(amf_ue_id, why.unwrap_or(FAILED), ignored, ctx);
            return;
        }
        let can_use_two = (source.as_ref()).is_some_and(|source| rrc::can_use_two(&source.rrc.0));
        (self.connections).expect(
            ran_ue_id,
            amf_ue_id,
            request.ue_ambr,
            can_use_two,
            ctx.now(),
        );
        let key = key_from(&request.security_context, here);
        let identity = self.await_phone(ran_ue_id, &key, ctx);
        let command = rrc::HandoverCommand {
            identity,
            chaining_count: request.security_context.chaining_count,
            has_new_key: request.has_new_key,
        };
        let container = TargetContainer {
            rrc: NasPdu(command.encode().to_vec()),
        };
        let Ok(container) = container.encode() else {
            self.forget_unknown(ran_ue_id, ctx);
            self.refuse_phone(amf_ue_id, FAILED, ignored, ctx);
            return;
        };
        self.note_assistance(ran_ue_id, request.assistance.as_ref(), request.reports);
        self.keep_context(ran_ue_id, request, key);
        if let Some(source) = source {
            self.handovers.histories.insert(ran_ue_id, source.history);
        }
        let answer = HandoverRequestAcknowledge {
            amf_ue_id,
            ran_ue_id,
            admitted: Some(admitted),
            failed: listed(failed),
            container,
            diagnostics: ignored,
        };
        self.send_n2(answer, ctx);
        ctx.emit(|| Event::PhoneExpected { ran_ue_id });
    }

    /// Waits for a phone that is still at another gNB, and that will have this key here. Returns
    /// the identity that it has to show.
    pub(crate) fn await_phone(
        &mut self,
        ran_ue_id: RanUeNgapId,
        key: &KGnb,
        ctx: &mut Ctx<'_>,
    ) -> u16 {
        let lost = Lost {
            timer: ctx.set_timer(ARRIVAL_TIMEOUT, Timer::Release(ran_ue_id)),
            expired: 0,
            sessions: Vec::new(),
        };
        self.connections.wait_for(ran_ue_id, lost);
        self.handovers.expect_key(ran_ue_id, key)
    }

    /// Keeps what the next gNB of a phone has to know, if there can be one on Xn.
    fn keep_context(&mut self, ran_ue_id: RanUeNgapId, request: &HandoverRequest, key: KGnb) {
        if !self.config.has_xn() {
            return;
        }
        let context = Context::new(
            request.guami,
            request.security_capabilities,
            key,
            request.security_context.chaining_count,
        );
        self.handovers.contexts.insert(ran_ue_id, context);
    }

    fn refuse_phone(
        &self,
        amf_ue_id: AmfUeNgapId,
        cause: Cause,
        ignored: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_>,
    ) {
        let failure = HandoverFailure {
            amf_ue_id,
            cause: Some(cause),
            diagnostics: ignored,
        };
        self.send_n2(failure, ctx);
        let cause = HandoverCause::N2(cause);
        ctx.emit(|| Event::PhoneNotTaken { cause });
    }

    /// Sets up the sessions of a phone that is not there yet. Returns those that work, and those
    /// that do not (§8.4.2.2), and why the first of these does not.
    fn take_over(
        &mut self,
        ran_ue_id: RanUeNgapId,
        request: &HandoverRequest,
        to_move: &[SessionToMove],
        ctx: &mut Ctx<'_>,
    ) -> (Vec<SessionItem>, Vec<SessionItem>, Option<Cause>) {
        let (mut admitted, mut failed) = (Vec::new(), Vec::new());
        let mut why = None;
        let sessions = request.sessions.iter().map(|wanted| {
            let transfer = SetupRequestTransfer::decode(&wanted.transfer.0);
            (wanted, transfer.map_err(|error| error.setup_failure()))
        });
        let mut sessions: Vec<_> = sessions.collect();
        if self.can_be_full() {
            sessions.sort_by_key(|(_, transfer)| {
                (transfer.as_ref()).map_or(u8::MAX, |transfer| Self::importance(&transfer.flows))
            });
        }
        for (wanted, transfer) in sessions {
            let session = wanted.session;
            let same = request.sessions.iter().filter(|it| it.session == session);
            let outcome = if same.count() > 1 {
                Err(failure(CauseRadioNetwork::MultiplePduSessionIdInstances))
            } else {
                let place = (ran_ue_id, session, wanted.slice);
                transfer.and_then(|transfer| self.admit(place, transfer, false, ctx))
            };
            let (list, transfer) = match outcome {
                Ok(admitted_session) => {
                    let offered = to_move.iter().filter(|it| it.session == session);
                    let offered = offered.flat_map(|it| &it.flows);
                    let offered: Vec<_> = offered
                        .filter(|flow| flow.is_forwarded)
                        .map(|flow| flow.id)
                        .collect();
                    let downlink = admitted_session.downlink;
                    let flows = admitted_session.flows;
                    let forwarding =
                        self.accept_forwarding(&offered, &flows, (Link::N3, downlink.teid));
                    let is_forwarded = |flow| {
                        let forwarding = forwarding.as_ref();
                        forwarding.is_some_and(|it| it.flows.contains(flow))
                    };
                    let flows = flows.iter().map(|flow| FlowToMove {
                        id: *flow,
                        is_forwarded: is_forwarded(flow),
                    });
                    let accepted = HandoverAcceptedTransfer {
                        downlink,
                        flows: flows.collect(),
                        forwarding: forwarding.and_then(|it| it.downlink),
                        protected: admitted_session.protected,
                        failed_flows: admitted_session.failed_flows,
                        bearers: Vec::new(),
                    };
                    (&mut admitted, accepted.encode())
                }
                Err(refusal) => {
                    why.get_or_insert(refusal.cause);
                    (&mut failed, refusal.encode())
                }
            };
            // What the gNB says about a session is never too much for the encoder.
            list.extend(transfer.map(|transfer| SessionItem { session, transfer }));
        }
        (admitted, failed, why)
    }

    /// A phone comes from another gNB (§8.4.3). If it is not expected any more, it has to connect
    /// anew. If it is here already, this is an old message, or came twice.
    ///
    /// One that does not have the key of the phone with this identity is not expected either, and
    /// the right one can still arrive.
    pub(crate) fn arrive(
        &mut self,
        phone: NodeId,
        identity: u16,
        (code, stays): ([u8; 4], bool),
        ctx: &mut Ctx<'_>,
    ) {
        let is_here = self.connections.of_phone(phone).is_some() || self.guests.is_here(phone);
        let is_expected = self.handovers.is_expected(identity, code);
        let refused = if self.handovers.coming.contains_key(&identity) {
            Event::ArrivalRefused { phone }
        } else {
            Event::Unexpected { from: phone }
        };
        // One that keeps its first gNB can have been told since then to come here for good. A release would end
        // that, so it only gets no answer (T304, TS 38.331 §5.3.5.8.3).
        if (is_here || stays) && !is_expected {
            ctx.emit(|| refused);
            return;
        }
        self.lose(phone, ReleaseReason::Reconnected, ctx);
        let coming = &mut self.handovers.coming;
        let coming = is_expected.then(|| coming.remove(&identity)).flatten();
        if let Some(Coming { id, .. }) = coming
            && self.guests.has(id)
        {
            self.guest_arrives(id, phone, ctx);
            return;
        }
        // It cannot use this gNB twice.
        self.leave_phone(phone, SecondCause::MnMobility, ctx);
        let arrived = coming.and_then(|it| self.connections.arrive(it.id, phone, ctx.now()));
        let Some((amf_ue_id, ran_ue_id, lost)) = arrived else {
            ctx.send(phone, Message::Downlink(Downlink::Release));
            ctx.emit(|| refused);
            return;
        };
        ctx.cancel_timer(lost.timer);
        ctx.send(phone, Message::Downlink(Downlink::Arrived));
        if self.handovers.is_from_xn(ran_ue_id) {
            self.request_switch(ran_ue_id, ctx);
        } else {
            let notify = HandoverNotify {
                amf_ue_id,
                ran_ue_id,
                location: Some(self.config.location()),
            };
            self.send_n2(notify, ctx);
            self.expect_end(ran_ue_id, HandoverPath::N2, ctx);
        }
        self.use_connection(ran_ue_id, ctx);
        ctx.emit(|| Event::PhoneArrived { phone, ran_ue_id });
        let sessions: Vec<PduSessionId> = self.sessions.of(ran_ue_id).map(|(id, _)| id).collect();
        for session in sessions {
            self.tell_set_up(phone, ran_ue_id, session, ctx);
        }
        self.deliver_forwarded(phone, ran_ue_id, ctx);
        if !self.handovers.is_from_xn(ran_ue_id) {
            self.let_go_if_leaving(ran_ue_id, ctx);
        }
    }
}
