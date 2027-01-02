//! Handover over Xn, without the AMF (TS 38.423 §8.2, TS 23.502 §4.9.1.2).
//!
//! The old gNB asks the new one to take over a phone, and sends the phone there. Once it has
//! arrived, the new one tells the AMF, and then the old one that it can forget the phone.
//!
//! Each try has a number of its own, so an answer that comes late is never taken for that to
//! another one.

use alloc::vec::Vec;
use core::time::Duration;

use rusty_core_codec::{
    ngap::{
        self, AmfUeNgapId, CauseTransport, CellIdentity, CriticalityDiagnostics, GlobalCell,
        PathNotSwitchedTransfer, PathSwitchRequest, PathSwitchRequestAcknowledge,
        PathSwitchRequestFailure, PathSwitchTransfer, PathSwitchedTransfer, RanUeNgapId,
        SessionItem, SetupRequestTransfer, Transfer,
    },
    rrc,
    session::{Ambr, BitRate, SecurityPolicy},
    xnap::{
        AdmittedSession, Cause, CauseMisc, CauseProtocol, CauseRadioNetwork, HandoverCancel,
        HandoverPreparationFailure, HandoverRequest, HandoverRequestAcknowledge, History,
        RefusedSession, SessionToSetUp, UeContext, UeContextRelease, UeXnapId,
    },
};
use rusty_core_crypto::key::KGnb;
use rusty_core_node::{NodeId, Time, TimerId};
use rusty_core_types::{PduSessionId, collections::BTreeSet};
use serde::{Deserialize, Serialize};

use crate::{
    CELL, Ctx, Downlink, Event, Gnb, HandoverCause, HandoverPath, Message, Neighbor, ReleaseReason,
    Timer,
    connections::Connection,
    context::Context,
    handover::{Handovers, Reason, Stage, Stop},
    sessions::listed,
    user_plane::Link,
    xn::{WRONG_STATE, send_xn},
};

/// How long the gNB waits for the AMF before it asks again to switch the path. Our choice.
const SWITCH_TIMEOUT: Duration = Duration::from_secs(3);
/// How often it asks. Our choice.
const SWITCH_TRIES: u8 = 3;
/// How long the gNB remembers the numbers of the tries of other gNBs. A message with one of them that
/// comes twice or late changes nothing. The specification has no such rule, because SCTP does neither.
/// It is longer than a try takes with everything that is repeated.
const MEMORY: Duration = Duration::from_secs(30);
/// How many of them it remembers at most for each gNB. Our choice.
const MAX_REMEMBERED: usize = 1024;

/// A phone goes to another gNB that was asked over Xn.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) struct OnXn {
    pub(crate) to: NodeId,
    /// The number of this try.
    pub(crate) source_id: UeXnapId,
    /// The number that the other gNB gave the phone, once it has answered.
    pub(crate) target_id: Option<UeXnapId>,
    /// Whether the other gNB asked for the phone, which rested, and not this one that it takes the phone.
    #[serde(default)]
    pub(crate) is_fetched: bool,
}

impl OnXn {
    /// Tells the other gNB that the phone does not come (TS 38.423 §8.2.3.2). If that one has fetched the phone,
    /// there is no message for this.
    pub(crate) fn cancel(self, cause: CauseRadioNetwork, ctx: &mut Ctx<'_>) {
        if self.is_fetched {
            return;
        }
        let cancel = HandoverCancel {
            source_id: self.source_id,
            target_id: self.target_id,
            cause: Some(Cause::RadioNetwork(cause)),
        };
        send_xn(self.to, cancel, ctx);
    }
}

/// Another gNB sends a phone over Xn, and the AMF does not know yet that it is here.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct FromXn {
    pub(crate) gnb: NodeId,
    /// The number that the phone has there.
    pub(crate) source_id: UeXnapId,
    /// What to tell the SMFs whose sessions do not work here.
    pub(crate) failed: Vec<SessionItem>,
    /// Once the phone is here.
    pub(crate) switch: Option<Switch>,
    /// When the phone came, if it rested and only says where it is. Then it can rest again once the path
    /// is switched.
    #[serde(default)]
    pub(crate) rests_on: Option<Time>,
}

/// The AMF was asked to switch the path.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) struct Switch {
    timer: TimerId,
    /// How often it was asked.
    tries: u8,
}

/// The AMF has answered, but was asked more than once. A request that reaches it only after the phone
/// has moved on would bring the path back here, because it looks like that of a phone that returns.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) struct AskedAgain {
    /// How many requests have no answer yet.
    unanswered: u8,
    /// When no answer comes any more.
    until: Time,
}

impl Handovers {
    /// The phone that another gNB names with the number of a try, if that gNB was asked.
    pub(crate) fn asked_for(
        &self,
        gnb: NodeId,
        source_id: UeXnapId,
    ) -> Option<(RanUeNgapId, OnXn)> {
        let id = *self.asked.get(&source_id)?;
        let xn = self.on_xn(id).filter(|xn| xn.to == gnb)?;
        Some((id, xn))
    }

    /// What the old and the new gNB call a phone that goes over Xn or has come from there.
    pub(crate) fn numbers_on_xn(&self, id: RanUeNgapId) -> Option<(UeXnapId, Option<UeXnapId>)> {
        let going = self.on_xn(id).map(|xn| (xn.source_id, xn.target_id));
        let from = || self.from_xn.get(&id);
        going.or_else(|| Some((from()?.source_id, Some(target_id(id)))))
    }

    /// The phone that another gNB sends or has sent with this number. The AMF has not switched its
    /// path yet.
    fn named_by(&self, gnb: NodeId, source_id: UeXnapId) -> Option<RanUeNgapId> {
        let mut all = self.from_xn.iter();
        let (id, _) = all.find(|(_, from)| (from.gnb, from.source_id) == (gnb, source_id))?;
        Some(*id)
    }

    /// Notes that the gNB heard of a try of another one, by its request or its cancellation. Returns
    /// whether that was the first time.
    pub(crate) fn is_new(&mut self, gnb: NodeId, source_id: UeXnapId, now: Time) -> bool {
        let tries = self.tries_of_others.entry(gnb).or_default();
        while (tries.front()).is_some_and(|(_, since)| now.since(*since) >= MEMORY) {
            tries.pop_front();
        }
        if tries.iter().any(|(id, _)| *id == source_id) {
            return false;
        }
        if tries.len() >= MAX_REMEMBERED {
            tries.pop_front();
        }
        tries.push_back((source_id, now));
        true
    }

    /// Whether the phone came over Xn or is on its way, and the AMF has not switched the path.
    pub(crate) fn is_from_xn(&self, id: RanUeNgapId) -> bool {
        self.from_xn.contains_key(&id)
    }

    /// The AMF or nobody has to be told any more where the phone came from.
    pub(crate) fn end_switch(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) -> Option<FromXn> {
        let from = self.from_xn.remove(&id)?;
        if let Some(Switch { timer, .. }) = from.switch {
            ctx.cancel_timer(timer);
        }
        Some(from)
    }

    /// The AMF has answered one of the requests to switch a path.
    fn first_answer(&mut self, id: RanUeNgapId, tries: u8, now: Time) {
        if tries > 1 {
            let asked = AskedAgain {
                unanswered: tries - 1,
                // The answer to the first request took no longer, so the others do not either.
                until: now.after(SWITCH_TIMEOUT * u32::from(SWITCH_TRIES)),
            };
            self.asked_again.insert(id, asked);
        }
    }

    /// Whether this answer belongs to another request to switch the same path.
    fn is_another_answer(&mut self, id: RanUeNgapId) -> bool {
        let Some(asked) = self.asked_again.get_mut(&id) else {
            return false;
        };
        asked.unanswered -= 1;
        if asked.unanswered == 0 {
            self.asked_again.remove(&id);
        }
        true
    }

    /// Whether a request to switch the path of this phone to here may still be on its way.
    pub(crate) fn can_be_claimed(&self, id: RanUeNgapId, now: Time) -> bool {
        let asked = self.asked_again.get(&id);
        asked.is_some_and(|asked| now < asked.until)
    }
}

impl Gnb {
    /// A new number for a phone about which this gNB talks to another one. It is no other's, also not
    /// that of a phone with two gNBs.
    pub(crate) fn new_xnap_id(&mut self) -> UeXnapId {
        loop {
            self.handovers.last_source_id = self.handovers.last_source_id.wrapping_add(1);
            let id = UeXnapId(self.handovers.last_source_id);
            let is_used = self.handovers.asked.contains_key(&id)
                || self.seconds.uses(id)
                || self.guests.uses(id);
            if !is_used {
                return id;
            }
        }
    }

    /// Asks another gNB over Xn to take over a phone (§8.2.1.2). Returns whether that was possible.
    pub(crate) fn ask_over_xn(
        &mut self,
        connection: Connection,
        to: NodeId,
        reason: Reason,
        ctx: &mut Ctx<'_>,
    ) -> bool {
        let neighbor = self.config.neighbors.get(&to);
        // There is no association with one that is off (TS 38.422 §7), so that the AMF has to say no.
        let Some(neighbor) = neighbor.filter(|_| self.links.is_up(to) && !ctx.is_off(to)) else {
            return false;
        };
        let context = self.context_for(connection, neighbor);
        let target = CellIdentity::new(neighbor.id, CELL)
            .ok()
            .map(|cell| GlobalCell {
                plmn: neighbor.plmn,
                cell,
            });
        let (Some((guami, context)), Some(target)) = (context, target) else {
            return false;
        };
        let history = History(self.history(connection, ctx.now()));
        let source_id = self.new_xnap_id();
        let request = HandoverRequest {
            source_id,
            cause: reason.on_xn(),
            target,
            guami,
            context,
            history: Some(history),
        };
        if !send_xn(to, request, ctx) {
            return false;
        }
        let xn = OnXn {
            to,
            source_id,
            target_id: None,
            is_fetched: false,
        };
        self.handovers.ask(connection.ran_id, xn, ctx);
        true
    }

    /// What another gNB needs to serve a phone, and the AMF of the phone.
    pub(crate) fn context_for(
        &self,
        connection: Connection,
        neighbor: &Neighbor,
    ) -> Option<(rusty_core_types::Guami, UeContext)> {
        let context = self.handovers.contexts.get(&connection.ran_id)?;
        let (key, chaining_count) = context.key_for(neighbor.cell.as_target()?);
        let sessions = self.sessions.of(connection.ran_id);
        let sessions = sessions.map(|(session, data)| {
            data.to_set_up(session, data.flows.iter().map(|flow| flow.id).collect())
        });
        let no_limit = Ambr {
            downlink: BitRate::MAX,
            uplink: BitRate::MAX,
        };
        let for_other = UeContext {
            amf_ue_id: connection.amf_id?,
            amf_address: self.config.amf_address,
            security_capabilities: context.capabilities,
            key,
            chaining_count,
            ambr: connection.limit.unwrap_or(no_limit),
            sessions: sessions.collect(),
            rrc: Transfer(rrc::handover_preparation(connection.can_use_two).to_vec()),
            slice_rates: self.connections.in_slices.rates(connection.ran_id),
        };
        Some((context.guami, for_other))
    }

    /// The other gNB is ready, so the phone goes (§8.2.1.2).
    pub(crate) fn taken_over_xn(
        &mut self,
        gnb: NodeId,
        answer: &HandoverRequestAcknowledge,
        ctx: &mut Ctx<'_>,
    ) {
        let asked = self.handovers.asked_for(gnb, answer.source_id);
        let asked =
            asked.filter(|(id, _)| self.handovers.stage(*id) == Some(Stage::Preparing(gnb)));
        let connection = asked.and_then(|(id, _)| self.connections.of_ran_id(id));
        let Some((connection, phone)) = connection.and_then(|it| Some((it, it.phone?))) else {
            ctx.emit(|| Event::Unexpected { from: gnb });
            if self.handovers.asked_for(gnb, answer.source_id).is_none() {
                // The other gNB waits for nothing.
                let nobody = OnXn {
                    to: gnb,
                    source_id: answer.source_id,
                    target_id: Some(answer.target_id),
                    is_fetched: false,
                };
                nobody.cancel(CauseRadioNetwork::ProcedureCancelled, ctx);
            }
            return;
        };
        let id = connection.ran_id;
        self.handovers.note_target_id(id, answer.target_id);
        let container = answer.container.as_ref();
        let command = container.and_then(|it| rrc::HandoverCommand::decode(&it.0));
        let Some(command) = command else {
            self.cancel_handover(connection, gnb, Stop::Unreadable, ctx);
            return;
        };
        let admitted = answer.admitted.as_deref().unwrap_or_default();
        self.leave_second_behind(id, CauseRadioNetwork::MnMobility, ctx);
        let wanted = (admitted.iter()).map(|it| (it.session, it.forwarding.as_ref()));
        self.forward_to(gnb, phone, id, &wanted.collect::<Vec<_>>());
        self.deliver_before_leaving(id, ctx);
        self.handovers.enter(id, Stage::Left, ctx);
        let without = self.stay_behind(id, |id| admitted.iter().any(|it| it.session == id));
        let downlink = Downlink::HandOver {
            to: gnb,
            command,
            without,
        };
        ctx.send(phone, Message::Downlink(downlink));
        ctx.emit(|| Event::PhoneSentAway { phone, to: gnb });
    }

    /// The other gNB does not take the phone, which stays (§8.2.1.3).
    pub(crate) fn refused_over_xn(
        &mut self,
        gnb: NodeId,
        failure: &HandoverPreparationFailure,
        ctx: &mut Ctx<'_>,
    ) {
        let asked = self.handovers.asked_for(gnb, failure.source_id);
        let asked =
            asked.filter(|(id, _)| self.handovers.stage(*id) == Some(Stage::Preparing(gnb)));
        let Some(connection) = asked.and_then(|(id, _)| self.connections.of_ran_id(id)) else {
            ctx.emit(|| Event::Unexpected { from: gnb });
            return;
        };
        self.handovers.end(connection.ran_id, ctx);
        let cause = failure.cause.map(HandoverCause::Xn);
        self.stays(connection, gnb, cause, ctx);
    }

    /// The phone is at the other gNB, and the AMF knows that (§8.2.7.2).
    pub(crate) fn phone_moved(
        &mut self,
        gnb: NodeId,
        message: &UeContextRelease,
        ctx: &mut Ctx<'_>,
    ) {
        if self.may_forget_guest(gnb, message, ctx) {
            return;
        }
        let asked = self.handovers.asked_for(gnb, message.source_id);
        // The gNB notes the number just before it sends the phone away.
        let asked = asked.filter(|(_, xn)| xn.target_id == Some(message.target_id));
        let Some((id, _)) = asked else {
            ctx.emit(|| Event::Unexpected { from: gnb });
            return;
        };
        self.handovers.end(id, ctx);
        self.release(id, ReleaseReason::HandedOver, ctx);
    }

    /// Another gNB wants to send a phone here (§8.2.1). This one can take it if at least one of its
    /// sessions works, and not too many others are on their way.
    pub(crate) fn expect_over_xn(
        &mut self,
        gnb: NodeId,
        request: HandoverRequest,
        ignored: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_>,
    ) {
        let source_id = request.source_id;
        if !self.handovers.is_new(gnb, source_id, ctx.now()) {
            // It came twice, or later than its cancellation.
            ctx.emit(|| Event::Unexpected { from: gnb });
            return;
        }
        if let Err(cause) = self.can_take(gnb, &request, ctx) {
            refuse(gnb, source_id, cause, ignored, ctx);
            return;
        }
        let context = request.context;
        let ran_ue_id = self.connections.reserve();
        let can_use_two = rrc::can_use_two(&context.rrc.0);
        (self.connections.in_slices).set(ran_ue_id, context.slice_rates.as_ref());
        let (admitted, refused) = self.take_sessions(ran_ue_id, context.sessions, false, ctx);
        if admitted.is_empty() {
            let cause = refused.first().and_then(|(session, _)| session.cause);
            let cause = cause.unwrap_or(Cause::Misc(CauseMisc::Unspecified));
            self.connections.in_slices.forget(ran_ue_id);
            refuse(gnb, source_id, cause, ignored, ctx);
            return;
        }
        self.end_earlier_try(context.amf_ue_id, ctx);
        (self.connections).expect(
            ran_ue_id,
            context.amf_ue_id,
            context.ambr,
            can_use_two,
            ctx.now(),
        );
        let (not_admitted, failed): (Vec<_>, Vec<_>) = refused.into_iter().unzip();
        let key = KGnb::from_bytes(*context.key.as_bytes());
        let command = rrc::HandoverCommand {
            identity: self.await_phone(ran_ue_id, &key, ctx),
            chaining_count: context.chaining_count,
            has_new_key: false,
        };
        let kept = Context::new(
            request.guami,
            context.security_capabilities,
            key,
            context.chaining_count,
        );
        self.handovers.contexts.insert(ran_ue_id, kept);
        if let Some(History(cells)) = request.history {
            self.handovers.histories.insert(ran_ue_id, cells);
        }
        let from = FromXn {
            gnb,
            source_id,
            failed: failed.into_iter().flatten().collect(),
            switch: None,
            rests_on: None,
        };
        self.handovers.from_xn.insert(ran_ue_id, from);
        let answer = HandoverRequestAcknowledge {
            source_id,
            target_id: target_id(ran_ue_id),
            admitted: Some(admitted),
            not_admitted: (!not_admitted.is_empty()).then_some(not_admitted),
            container: Some(Transfer(command.encode().to_vec())),
            diagnostics: ignored,
        };
        send_xn(gnb, answer, ctx);
        ctx.emit(|| Event::PhoneExpected { ran_ue_id });
    }

    /// Why the gNB cannot take the phone. The specification leaves the causes to us.
    fn can_take(
        &mut self,
        gnb: NodeId,
        request: &HandoverRequest,
        ctx: &mut Ctx<'_>,
    ) -> Result<(), Cause> {
        let here = self.config.location();
        let cause = if self.goodbye.is_some() {
            CauseRadioNetwork::SwitchOffOngoing
        } else if !self.takes_phones() || !self.links.is_up(gnb) {
            return Err(WRONG_STATE);
        } else if !self.links.belongs_to_group_of(&request.guami) {
            CauseRadioNetwork::UnknownGuami
        } else if (request.target.plmn, request.target.cell) != (here.cell_plmn, here.cell) {
            CauseRadioNetwork::CellNotAvailable
        } else if self.handovers.is_full() {
            CauseRadioNetwork::NoRadioResourcesAvailableInTargetCell
        } else if !self.may_expect(request.context.amf_ue_id, gnb) {
            // No two phones have the same number there. The gNB may still wait for the AMF to end
            // an older connection of this one, or for this one to come from another gNB.
            CauseRadioNetwork::Unspecified
        } else if !self.finds_room(ctx) {
            CauseRadioNetwork::NoRadioResourcesAvailableInTargetCell
        } else {
            return Ok(());
        };
        Err(Cause::RadioNetwork(cause))
    }

    /// Sets up the sessions of a phone that is not there yet. Returns those that work, and those
    /// that do not with what to tell the SMF.
    pub(crate) fn take_sessions(
        &mut self,
        ran_ue_id: RanUeNgapId,
        mut sessions: Vec<SessionToSetUp>,
        needs_all: bool,
        ctx: &mut Ctx<'_>,
    ) -> (
        Vec<AdmittedSession>,
        Vec<(RefusedSession, Option<SessionItem>)>,
    ) {
        let (mut admitted, mut refused) = (Vec::new(), Vec::new());
        let mut seen = BTreeSet::new();
        let mut twice = BTreeSet::new();
        for wanted in &sessions {
            if !seen.insert(wanted.session) {
                twice.insert(wanted.session);
            }
        }
        if self.can_be_full() {
            sessions.sort_by_key(|wanted| Self::importance(&wanted.flows));
        }
        for wanted in sessions {
            let session = wanted.session;
            let outcome = if twice.contains(&session) {
                let cause = ngap::CauseRadioNetwork::MultiplePduSessionIdInstances;
                Err(ngap::Cause::RadioNetwork(cause))
            } else if !self.config.slices.contains(&wanted.slice) {
                let cause = ngap::CauseRadioNetwork::SliceNotSupported;
                Err(ngap::Cause::RadioNetwork(cause))
            } else {
                let offered = wanted.forwarding;
                let transfer = SetupRequestTransfer {
                    ambr: wanted.ambr,
                    uplink: wanted.uplink,
                    session_type: wanted.session_type,
                    security: wanted.security,
                    flows: wanted.flows,
                };
                let outcome =
                    self.admit((ran_ue_id, session, wanted.slice), transfer, needs_all, ctx);
                (outcome.map(|works| (works, offered))).map_err(|failure| failure.cause)
            };
            match outcome {
                Ok((works, offered)) => {
                    let downlink = works.downlink.teid;
                    let forwarding =
                        self.accept_forwarding(&offered, &works.flows, (Link::Xn, downlink));
                    let failed = works.failed_flows.into_iter();
                    admitted.push(AdmittedSession {
                        session,
                        flows: works.flows,
                        failed_flows: failed
                            .map(|(flow, cause)| (flow, Some(on_xn(cause))))
                            .collect(),
                        forwarding,
                    });
                }
                Err(cause) => {
                    let refusal = RefusedSession {
                        session,
                        cause: Some(on_xn(cause)),
                    };
                    let transfer = PathNotSwitchedTransfer { cause }.encode().ok();
                    let item = transfer.map(|transfer| SessionItem { session, transfer });
                    refused.push((refusal, item));
                }
            }
        }
        (admitted, refused)
    }

    /// The phone does not come (§8.2.3.2). If it is there already, this changes nothing. If the gNB
    /// does not know the try, it ignores the message (§8.2.3.4), but also the request if that comes
    /// later (see [`MEMORY`]).
    pub(crate) fn cancelled_over_xn(
        &mut self,
        gnb: NodeId,
        cancel: &HandoverCancel,
        ctx: &mut Ctx<'_>,
    ) {
        let named = self.handovers.named_by(gnb, cancel.source_id);
        if let Some(id) = named
            && self.handovers.stop_expecting(id)
        {
            self.forget_unknown(id, ctx);
        } else if self.links.is_up(gnb) {
            // The request may be late. The gNB ignores it then.
            self.handovers.is_new(gnb, cancel.source_id, ctx.now());
        }
    }

    /// The other gNB started anew. It does not send the phones that are not here yet any more, and
    /// gives their numbers to others.
    pub(crate) fn forget_those_from(&mut self, gnb: NodeId, ctx: &mut Ctx<'_>) {
        let ids = (self.handovers.from_xn.iter()).filter(|(_, from)| from.gnb == gnb);
        let ids: Vec<_> = ids.map(|(id, _)| *id).collect();
        self.handovers.tries_of_others.remove(&gnb);
        for id in ids {
            if self.handovers.stop_expecting(id) {
                self.forget_unknown(id, ctx);
            }
        }
    }

    /// Whether the gNB can wait for a phone that the AMF knows by this number, and which `gnb` sends
    /// here. It cannot if the phone is here, or somebody else is about to send it. When in doubt it
    /// refuses, because then the phone keeps its connection and is sent again soon.
    pub(crate) fn may_expect(&self, amf_ue_id: AmfUeNgapId, gnb: NodeId) -> bool {
        let Some(Connection { ran_id, .. }) = self.connections.of_amf_id(amf_ue_id) else {
            return true;
        };
        if let Some(before) = self.handovers.from_xn.get(&ran_id) {
            // The other gNB tries it anew. The cancellation got lost.
            return gnb == before.gnb && self.handovers.is_coming(ran_id);
        }
        // If this gNB sent the phone to the one that sends it here now, it got there. The message
        // that says so was lost.
        let xn = self.handovers.on_xn(ran_id);
        self.handovers.has_left(ran_id) && xn.is_some_and(|xn| xn.to == gnb)
    }

    /// Ends what [`Self::may_expect`] allows to end.
    pub(crate) fn end_earlier_try(&mut self, amf_ue_id: AmfUeNgapId, ctx: &mut Ctx<'_>) {
        let Some(Connection { ran_id, .. }) = self.connections.of_amf_id(amf_ue_id) else {
            return;
        };
        if self.handovers.has_left(ran_id) {
            self.handovers.end(ran_id, ctx);
            self.release(ran_id, ReleaseReason::HandedOver, ctx);
        } else if self.handovers.stop_expecting(ran_id) {
            self.forget_unknown(ran_id, ctx);
        }
    }

    /// Forgets a phone that did not come, and of which the AMF does not know.
    pub(crate) fn forget_unknown(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) {
        self.handovers.forget(id, ctx);
        self.seconds.refusals.forget(id);
        self.remove_sessions(id, false, ctx);
        if let Some((_, Some(lost))) = self.connections.remove(id) {
            ctx.cancel_timer(lost.timer);
        }
    }

    /// Tells the AMF that a phone is here now, which came over Xn (TS 38.413 §8.4.4.2).
    pub(crate) fn request_switch(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) {
        let connection = self.connections.of_ran_id(id);
        let Some(amf_ue_id) = connection.and_then(|connection| connection.amf_id) else {
            return;
        };
        let context = self.handovers.contexts.get(&id);
        let capabilities = context.map(|context| context.capabilities);
        let Some(from) = self.handovers.from_xn.get_mut(&id) else {
            return;
        };
        let tries = from.switch.map_or(0, |switch| switch.tries) + 1;
        let timer = ctx.set_timer(SWITCH_TIMEOUT, Timer::PathSwitch(id));
        from.switch = Some(Switch { timer, tries });
        let failed = listed(from.failed.clone());
        let sessions = self.sessions.of(id).filter_map(|(session, data)| {
            let transfer = PathSwitchTransfer {
                downlink: self.tunnel_to(data.downlink),
                security: data.security,
                flows: data.flows.iter().map(|flow| flow.id).collect(),
            };
            // What the gNB says about a session is never too much for the encoder.
            let transfer = transfer.encode().ok()?;
            Some(SessionItem { session, transfer })
        });
        let request = PathSwitchRequest {
            ran_ue_id: id,
            amf_ue_id,
            location: Some(self.config.location()),
            security_capabilities: capabilities,
            sessions: sessions.collect(),
            failed,
        };
        self.send_n2(request, ctx);
    }

    /// The AMF did not answer. The gNB asks again, because either message may be lost, and then
    /// gives up the phone.
    pub(crate) fn switch_expired(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) {
        let from = self.handovers.from_xn.get(&id);
        let Some(Switch { tries, .. }) = from.and_then(|from| from.switch) else {
            return;
        };
        if tries < SWITCH_TRIES {
            self.request_switch(id, ctx);
            return;
        }
        let connection = self.connections.of_ran_id(id);
        if let Some(phone) = connection.and_then(|connection| connection.phone) {
            self.lose(phone, ReleaseReason::PathNotSwitched, ctx);
            ctx.send(phone, Message::Downlink(Downlink::Release));
        }
    }

    /// A phone that came over Xn is gone before the AMF has answered. Nobody needs what the old gNB
    /// still has of it (TS 38.423 §8.2.7). If the AMF does not answer, it can still believe the phone
    /// there, so the old gNB has to find out by itself.
    pub(crate) fn tell_old_gnb(&self, id: RanUeNgapId, reason: ReleaseReason, ctx: &mut Ctx<'_>) {
        let from = self.handovers.from_xn.get(&id);
        let has_asked = from.filter(|from| from.switch.is_some());
        if let Some(from) = has_asked.filter(|_| reason != ReleaseReason::PathNotSwitched) {
            let release = UeContextRelease {
                source_id: from.source_id,
                target_id: target_id(id),
            };
            send_xn(from.gnb, release, ctx);
        }
    }

    /// The core sends the packets for the phone here now (TS 38.413 §8.4.4.2).
    pub(crate) fn path_switched(
        &mut self,
        answer: &PathSwitchRequestAcknowledge,
        ctx: &mut Ctx<'_>,
    ) {
        let connection = self.identify(answer.amf_ue_id, answer.ran_ue_id, ctx);
        let Some(Connection { ran_id, phone, .. }) = connection else {
            return;
        };
        // The phone is gone since, or not here yet.
        let Some(phone) = phone else {
            self.unexpected(ctx);
            return;
        };
        let Some(from) = self.handovers.end_switch(ran_id, ctx) else {
            if !self.handovers.is_another_answer(ran_id) {
                self.unexpected(ctx);
            }
            return;
        };
        let tries = from.switch.map_or(0, |switch| switch.tries);
        self.handovers.first_answer(ran_id, tries, ctx.now());
        let here = self.config.cell.as_target();
        if let (Some(context), Some(here)) = (self.handovers.contexts.get_mut(&ran_id), here) {
            context.capabilities = answer.security_capabilities.unwrap_or(context.capabilities);
            if answer.has_new_key {
                // The gNB should use it at once (TS 33.501 §6.9.2.3.2).
                context.take_key(&answer.security_context, here);
                let new_key = Downlink::NewKey(answer.security_context.chaining_count);
                ctx.send(phone, Message::Downlink(new_key));
            } else {
                context.keep_next(&answer.security_context);
            }
        }
        let mut unprotected = Vec::new();
        for SessionItem { session, transfer } in answer.switched.iter().flatten() {
            let switched = PathSwitchedTransfer::decode(&transfer.0).unwrap_or_default();
            if let Some(uplink) = switched.uplink {
                self.sessions.change_uplink(ran_id, *session, uplink);
            }
            if let Some(policy) = switched.security
                && let Err(cause) = self.change_protection((phone, ran_id), *session, policy, ctx)
            {
                unprotected.push((*session, ngap::Cause::RadioNetwork(cause)));
            }
        }
        for SessionItem { session, .. } in answer.released.iter().flatten() {
            let session = *session;
            if self.remove_session(ran_id, session, false, ctx) {
                ctx.emit(|| Event::SessionReleased { phone, session });
                // Nobody else tells the phone, which would send its packets for nothing.
                let released = Downlink::SessionReleased { session };
                ctx.send(phone, Message::Downlink(released));
            }
        }
        self.note_assistance(ran_id, answer.assistance.as_ref(), answer.reports);
        self.report_arrival(ran_id, answer.reports, ctx);
        self.expect_end(ran_id, HandoverPath::Xn, ctx);
        let release = UeContextRelease {
            source_id: from.source_id,
            target_id: target_id(ran_id),
        };
        send_xn(from.gnb, release, ctx);
        ctx.emit(|| Event::PathSwitched { phone });
        if let Some(connection) = connection {
            for (session, cause) in unprotected {
                self.let_go(connection, session, cause, ctx);
            }
        }
        let last_used = self.connections.last_used(ran_id);
        if from.rests_on.is_some_and(|came| last_used <= Some(came)) {
            // Its timer goes on. If the phone cannot rest now, it may do so then.
            self.let_rest(ran_id, true, ctx);
        }
        self.let_go_if_leaving(ran_id, ctx);
    }

    /// The old gNB said something else about the protection of a session than the SMF wants, which
    /// counts from now on (TS 33.501 §6.6.1). If this gNB cannot do it, returns why.
    fn change_protection(
        &mut self,
        (phone, id): (NodeId, RanUeNgapId),
        session: PduSessionId,
        policy: SecurityPolicy,
        ctx: &mut Ctx<'_>,
    ) -> Result<(), ngap::CauseRadioNetwork> {
        let decision = self.config.protect(policy);
        let Some(data) = self.sessions.get_mut(id, session) else {
            return Ok(());
        };
        ctx.emit(|| Event::ProtectionChanged {
            phone,
            session,
            wanted: policy.wanted,
            protected: decision.ok(),
        });
        data.security = Some((policy, decision?));
        Ok(())
    }

    /// The core does not send packets for the phone here, which has to connect again (TS 38.413
    /// §8.4.4.3). The AMF has forgotten this connection. The old gNB finds out by itself.
    pub(crate) fn path_not_switched(
        &mut self,
        failure: &PathSwitchRequestFailure,
        ctx: &mut Ctx<'_>,
    ) {
        let connection = self.identify(failure.amf_ue_id, failure.ran_ue_id, ctx);
        let Some(Connection { ran_id, .. }) = connection else {
            return;
        };
        let from = self.handovers.from_xn.get(&ran_id);
        if from.is_some_and(|from| from.switch.is_some())
            || self.handovers.is_another_answer(ran_id)
        {
            self.release(ran_id, ReleaseReason::PathNotSwitched, ctx);
        } else {
            self.unexpected(ctx);
        }
    }
}

/// The number that the phone has for the other gNB, the same as for the AMF.
pub(crate) const fn target_id(RanUeNgapId(id): RanUeNgapId) -> UeXnapId {
    UeXnapId(id)
}

fn refuse(
    gnb: NodeId,
    source_id: UeXnapId,
    cause: Cause,
    diagnostics: Option<CriticalityDiagnostics>,
    ctx: &mut Ctx<'_>,
) {
    let failure = HandoverPreparationFailure {
        source_id,
        cause: Some(cause),
        diagnostics,
    };
    send_xn(gnb, failure, ctx);
    let cause = HandoverCause::Xn(cause);
    ctx.emit(|| Event::PhoneNotTaken { cause });
}

/// Why a session or a flow does not work, for another gNB.
fn on_xn(cause: ngap::Cause) -> Cause {
    use ngap::CauseRadioNetwork as Ng;
    match cause {
        ngap::Cause::RadioNetwork(cause) => Cause::RadioNetwork(match cause {
            Ng::InvalidQosCombination => CauseRadioNetwork::InvalidQosCombination,
            Ng::MultipleQosFlowIdInstances => CauseRadioNetwork::MultipleQosFlowIdInstances,
            Ng::MultiplePduSessionIdInstances => CauseRadioNetwork::MultiplePduSessionIdInstances,
            Ng::UpIntegrityProtectionNotPossible => {
                CauseRadioNetwork::UpIntegrityProtectionNotPossible
            }
            Ng::UpConfidentialityProtectionNotPossible => {
                CauseRadioNetwork::UpConfidentialityProtectionNotPossible
            }
            Ng::SliceNotSupported => CauseRadioNetwork::SliceNotSupportedByNgRan,
            Ng::RadioResourcesNotAvailable => CauseRadioNetwork::NoRadioResourcesAvailable,
            _ => CauseRadioNetwork::Unspecified,
        }),
        ngap::Cause::Transport(CauseTransport::TransportResourceUnavailable) => {
            Cause::Transport(CauseTransport::TransportResourceUnavailable)
        }
        ngap::Cause::Transport(_) => Cause::Transport(CauseTransport::Unspecified),
        ngap::Cause::Protocol(_) => Cause::Protocol(CauseProtocol::Unspecified),
        _ => Cause::Misc(CauseMisc::Unspecified),
    }
}
