//! Sends phones to other gNBs and takes theirs, through the AMF (TS 38.413 §8.4,
//! TS 23.502 §4.9.1.3).
//!
//! The phone says which gNB it hears better. Its gNB asks the AMF to have that one take it over,
//! and tells the phone to go once it may.

use alloc::{collections::BTreeMap, vec, vec::Vec};
use core::time::Duration;

use rusty_core_codec::{
    ngap::{
        AmfUeNgapId, Cause, CauseProtocol, CauseRadioNetwork, CellIdentity, CellSize,
        CriticalityDiagnostics, FlowToMove, GlobalCell, HandoverAcceptedTransfer, HandoverCancel,
        HandoverCommand, HandoverFailure, HandoverNotify, HandoverPreparationFailure,
        HandoverRequest, HandoverRequestAcknowledge, HandoverRequired, HandoverRequiredTransfer,
        HandoverTarget, HandoverType, NasPdu, RanUeNgapId, SessionItem, SessionToMove,
        SourceContainer, TargetContainer, VisitedCell,
    },
    rrc,
};
use rusty_core_node::{NodeId, Time, TimerId};
use rusty_core_types::PduSessionId;
use serde::{Deserialize, Serialize};

use crate::{
    CELL, Ctx, Downlink, Event, Gnb, Message, Neighbor, ReleaseReason, Setup, Timer,
    connections::{Connection, Lost},
    n2::WRONG_STATE,
    sessions::{failure, listed},
};

/// `TNGRELOCprep`: how long the AMF may take to have the other gNB ready. TS 38.413 leaves the
/// value to us. Our AMF waits longer.
const PREPARATION_TIMEOUT: Duration = Duration::from_secs(5);
/// `TNGRELOCoverall`: how long the phone may then take to arrive there. The value is our choice.
const OVERALL_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the gNB waits for a phone that another one sends. Our choice: more than the two
/// others together, so that the old gNB is the one that decides.
const ARRIVAL_TIMEOUT: Duration = Duration::from_secs(15);
/// The most cells that a history can have (TS 38.413 §9.3.1.95).
const MAX_HISTORY: usize = 16;

/// The phones that go to other gNBs or come from there.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Handovers {
    leaving: BTreeMap<RanUeNgapId, Leaving>,
    /// The phones that are on their way here, by the identity that they show when they arrive.
    coming: BTreeMap<u16, RanUeNgapId>,
    last_identity: u16,
    /// The cells where phones were that came from another gNB, the latest first.
    histories: BTreeMap<RanUeNgapId, Vec<VisitedCell>>,
}

/// A phone that is about to go to another gNB, or has left.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct Leaving {
    to: NodeId,
    timer: TimerId,
    has_left: bool,
}

impl Handovers {
    /// An identity that no other phone on its way has.
    fn new_identity(&mut self) -> u16 {
        loop {
            self.last_identity = self.last_identity.wrapping_add(1);
            if !self.coming.contains_key(&self.last_identity) {
                return self.last_identity;
            }
        }
    }

    /// Whether the phone was sent to another gNB.
    pub(crate) fn has_left(&self, id: RanUeNgapId) -> bool {
        self.leaving
            .get(&id)
            .is_some_and(|leaving| leaving.has_left)
    }

    /// Whether the phone was not there yet. It is not expected any more.
    pub(crate) fn stop_expecting(&mut self, id: RanUeNgapId) -> bool {
        let expected = self.coming.len();
        self.coming.retain(|_, other| *other != id);
        self.coming.len() < expected
    }

    /// Forgets a phone that is gone from here.
    pub(crate) fn forget(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) {
        if let Some(leaving) = self.leaving.remove(&id) {
            ctx.cancel_timer(leaving.timer);
        }
        self.stop_expecting(id);
        self.histories.remove(&id);
    }
}

/// A request that cannot be sent, because it says too much or the gNB does not know enough.
struct Impossible;

impl Gnb {
    /// A phone hears another gNB better, which it says again as long as that is so. Asks the AMF
    /// for a handover (§8.4.1.2), unless one is under way.
    ///
    /// The request has to name a session, so a phone without one stays.
    pub(crate) fn hears_better(&mut self, phone: NodeId, to: NodeId, ctx: &mut Ctx<'_>) {
        let connection = self.connections.of_phone(phone);
        let Some((connection, amf_ue_id)) = connection.and_then(|it| Some((it, it.amf_id?))) else {
            ctx.emit(|| Event::Unexpected { from: phone });
            return;
        };
        let ran_ue_id = connection.ran_id;
        let is_busy = self.handovers.leaving.contains_key(&ran_ue_id);
        let has_sessions = self.sessions.of(ran_ue_id).next().is_some();
        let Some(neighbor) = self.config.neighbors.get(&to) else {
            return;
        };
        if is_busy || !has_sessions {
            return;
        }
        let request = self.handover_request(connection, amf_ue_id, neighbor, ctx.now());
        let is_sent = request.is_ok_and(|request| self.send_n2(request, ctx));
        if is_sent {
            let leaving = Leaving {
                to,
                timer: ctx.set_timer(PREPARATION_TIMEOUT, Timer::Handover(ran_ue_id)),
                has_left: false,
            };
            self.handovers.leaving.insert(ran_ue_id, leaving);
            ctx.emit(|| Event::HandoverRequested { phone, to });
        }
    }

    fn handover_request(
        &self,
        connection: Connection,
        amf_ue_id: AmfUeNgapId,
        neighbor: &Neighbor,
        now: Time,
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
        // Packets that are still here are not forwarded.
        let to_move = self.sessions.of(ran_ue_id).map(|(session, data)| {
            let flows = data.flows.iter().map(|flow| FlowToMove {
                id: flow.id,
                is_forwarded: false,
            });
            SessionToMove {
                session,
                flows: flows.collect(),
            }
        });
        let HandoverTarget { gnb, .. } = neighbor.target();
        let container = SourceContainer {
            rrc: NasPdu(rrc::HANDOVER_PREPARATION.to_vec()),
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
            cause: Some(Cause::RadioNetwork(
                CauseRadioNetwork::HandoverDesirableForRadioReason,
            )),
            target: neighbor.target(),
            has_direct_path: false,
            sessions: sessions.collect(),
            container: container.encode().map_err(|_| Impossible)?,
        })
    }

    /// The cells where a phone was, with this one in front (TS 38.413 §9.3.1.95).
    fn history(&self, connection: Connection, now: Time) -> Vec<VisitedCell> {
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
        let before = before.into_iter().flatten().copied();
        vec![here]
            .into_iter()
            .chain(before)
            .take(MAX_HISTORY)
            .collect()
    }

    /// The other gNB is ready, so the phone goes (§8.4.1.2). After a cancellation, this is
    /// ignored (§8.4.1.3).
    pub(crate) fn handover_commanded(&mut self, command: &HandoverCommand, ctx: &mut Ctx<'_>) {
        let (amf_ue_id, ran_ue_id) = (command.amf_ue_id, command.ran_ue_id);
        let Some(connection) = self.identify(amf_ue_id, ran_ue_id, ctx) else {
            return;
        };
        let leaving = self.handovers.leaving.get_mut(&ran_ue_id);
        let leaving = leaving.filter(|leaving| !leaving.has_left);
        let (Some(leaving), Some(phone)) = (leaving, connection.phone) else {
            self.unexpected(ctx);
            return;
        };
        let container = TargetContainer::decode(&command.container.0).ok();
        let Some(rrc::HandoverCommand { identity, .. }) =
            container.and_then(|container| rrc::HandoverCommand::decode(&container.rrc.0))
        else {
            let cause = Cause::Protocol(CauseProtocol::SemanticError);
            self.cancel_handover(connection, cause, ctx);
            return;
        };
        leaving.has_left = true;
        ctx.cancel_timer(leaving.timer);
        leaving.timer = ctx.set_timer(OVERALL_TIMEOUT, Timer::Handover(ran_ue_id));
        let to = leaving.to;
        let downlink = Downlink::HandOver { to, identity };
        ctx.send(phone, Message::Downlink(downlink));
        ctx.emit(|| Event::PhoneSentAway { phone, to });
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
        if self.handovers.has_left(connection.ran_id) || !self.stays(connection, failure.cause, ctx)
        {
            self.unexpected(ctx);
        }
    }

    /// The core changes a session of a phone while a handover is prepared, which has to stop then
    /// (§8.4.1.2). The gNB does not wait for the answer of the AMF, because that gets the
    /// cancellation first in any case.
    pub(crate) fn sessions_change(&mut self, connection: Connection, ctx: &mut Ctx<'_>) {
        let leaving = self.handovers.leaving.get(&connection.ran_id);
        if leaving.is_some_and(|leaving| !leaving.has_left) {
            let cause = Cause::RadioNetwork(CauseRadioNetwork::HandoverCancelled);
            self.cancel_handover(connection, cause, ctx);
        }
    }

    /// The other gNB was not ready in time (§8.4.1.3), or the phone did not get there.
    pub(crate) fn handover_expired(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) {
        // The timer of a phone that is gone was cancelled.
        let Some(connection) = self.connections.of_ran_id(id) else {
            return;
        };
        if self.handovers.has_left(id) {
            if let Some(phone) = connection.phone {
                self.lose(phone, ReleaseReason::HandoverExpired, ctx);
            }
        } else {
            let cause = Cause::RadioNetwork(CauseRadioNetwork::TngRelocPrepExpiry);
            self.cancel_handover(connection, cause, ctx);
        }
    }

    /// Tells the AMF that the phone stays (§8.4.5.2). Its answer changes nothing (§8.4.5.4).
    fn cancel_handover(&mut self, connection: Connection, cause: Cause, ctx: &mut Ctx<'_>) {
        if let Some(amf_ue_id) = connection.amf_id {
            let cancel = HandoverCancel {
                amf_ue_id,
                ran_ue_id: connection.ran_id,
                cause: Some(cause),
            };
            self.send_n2(cancel, ctx);
        }
        self.stays(connection, Some(cause), ctx);
    }

    /// Returns whether the phone was about to go.
    fn stays(&mut self, connection: Connection, cause: Option<Cause>, ctx: &mut Ctx<'_>) -> bool {
        let Some(leaving) = self.handovers.leaving.remove(&connection.ran_id) else {
            return false;
        };
        ctx.cancel_timer(leaving.timer);
        if let Some(phone) = connection.phone {
            ctx.emit(|| Event::HandoverFailed { phone, cause });
        }
        true
    }

    /// Another gNB wants to send a phone here (§8.4.2). Whether this one can take it depends only
    /// on its sessions.
    pub(crate) fn expect_phone(
        &mut self,
        request: &HandoverRequest,
        ignored: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_>,
    ) {
        let amf_ue_id = request.amf_ue_id;
        let refusal = if self.setup != Setup::Complete {
            Some(WRONG_STATE)
        } else if self.connections.of_amf_id(amf_ue_id).is_some() {
            // No two phones have the same number there (§10.6).
            let cause = CauseRadioNetwork::InconsistentRemoteUeNgapId;
            Some(Cause::RadioNetwork(cause))
        } else {
            None
        };
        if let Some(cause) = refusal {
            self.refuse_phone(amf_ue_id, cause, ignored, ctx);
            return;
        }
        let ran_ue_id = self.connections.expect(amf_ue_id, ctx.now());
        let (admitted, failed) = self.take_over(ran_ue_id, request);
        let identity = self.handovers.new_identity();
        let command = rrc::HandoverCommand {
            identity,
            chaining_count: request.security_context.chaining_count,
            has_new_key: request.has_new_key,
        };
        let container = TargetContainer {
            rrc: NasPdu(command.encode().to_vec()),
        };
        let container = match container.encode() {
            Ok(container) if !admitted.is_empty() => container,
            _ => {
                self.sessions.remove_all(ran_ue_id);
                self.connections.remove(ran_ue_id);
                let cause = CauseRadioNetwork::HoFailureInTarget5gcNgranNodeOrTargetSystem;
                self.refuse_phone(amf_ue_id, Cause::RadioNetwork(cause), ignored, ctx);
                return;
            }
        };
        let lost = Lost {
            timer: ctx.set_timer(ARRIVAL_TIMEOUT, Timer::Release(ran_ue_id)),
            expired: 0,
            sessions: Vec::new(),
        };
        self.connections.wait_for(ran_ue_id, lost);
        self.handovers.coming.insert(identity, ran_ue_id);
        // A container that this gNB cannot read has nothing that it needs.
        if let Ok(source) = SourceContainer::decode(&request.container.0) {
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
        ctx.emit(|| Event::PhoneNotTaken { cause });
    }

    /// Sets up the sessions of a phone that is not there yet. Returns those that work, and those
    /// that do not (§8.4.2.2).
    fn take_over(
        &mut self,
        ran_ue_id: RanUeNgapId,
        request: &HandoverRequest,
    ) -> (Vec<SessionItem>, Vec<SessionItem>) {
        let (mut admitted, mut failed) = (Vec::new(), Vec::new());
        for wanted in &request.sessions {
            let session = wanted.session;
            let same = request.sessions.iter().filter(|it| it.session == session);
            let outcome = if same.count() > 1 {
                Err(failure(CauseRadioNetwork::MultiplePduSessionIdInstances))
            } else {
                self.admit(ran_ue_id, session, wanted.slice, &wanted.transfer)
            };
            let (list, transfer) = match outcome {
                Ok(admitted_session) => {
                    let flows = admitted_session.flows.into_iter();
                    let accepted = HandoverAcceptedTransfer {
                        downlink: admitted_session.downlink,
                        forwarding: None,
                        flows: flows
                            .map(|id| FlowToMove {
                                id,
                                is_forwarded: false,
                            })
                            .collect(),
                        failed_flows: admitted_session.failed_flows,
                    };
                    (&mut admitted, accepted.encode())
                }
                Err(refusal) => (&mut failed, refusal.encode()),
            };
            // What the gNB says about a session is never too much for the encoder.
            list.extend(transfer.map(|transfer| SessionItem { session, transfer }));
        }
        (admitted, failed)
    }

    /// A phone comes from another gNB (§8.4.3). If it is not expected any more, it has to connect
    /// anew.
    pub(crate) fn arrive(&mut self, phone: NodeId, identity: u16, ctx: &mut Ctx<'_>) {
        self.lose(phone, ReleaseReason::Reconnected, ctx);
        let ran_ue_id = self.handovers.coming.remove(&identity);
        let arrived = ran_ue_id.and_then(|id| self.connections.arrive(id, phone, ctx.now()));
        let Some((amf_ue_id, ran_ue_id, lost)) = arrived else {
            ctx.send(phone, Message::Downlink(Downlink::Release));
            ctx.emit(|| Event::Unexpected { from: phone });
            return;
        };
        ctx.cancel_timer(lost.timer);
        let notify = HandoverNotify {
            amf_ue_id,
            ran_ue_id,
            location: Some(self.config.location()),
        };
        self.send_n2(notify, ctx);
        self.use_connection(ran_ue_id, ctx);
        ctx.emit(|| Event::PhoneArrived { phone, ran_ue_id });
        let sessions: Vec<PduSessionId> = self.sessions.of(ran_ue_id).map(|(id, _)| id).collect();
        for session in sessions {
            ctx.emit(|| Event::SessionSetUp { phone, session });
        }
    }
}
