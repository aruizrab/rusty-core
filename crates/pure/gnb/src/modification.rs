//! Changes of the data sessions of connected phones (TS 38.413 §8.2.3), and of what the gNB knows
//! about a phone (§8.3.4).

use alloc::vec::Vec;

use rusty_core_codec::ngap::{
    Cause, CauseRadioNetwork, CriticalityDiagnostics, InactiveReports, ModifyRequestTransfer,
    ModifyResponseTransfer, PduSessionResourceModifyRequest, PduSessionResourceModifyResponse,
    QosFlow, RanUeNgapId, RrcState, SessionItem, SessionToModify, SetupFailureTransfer,
    UeContextModificationFailure, UeContextModificationRequest, UeContextModificationResponse,
};
use rusty_core_node::NodeId;
use rusty_core_types::{
    Gather as _, PduSessionId, Qfi,
    collections::{BTreeMap, BTreeSet},
};

use crate::{
    Ctx, DataSession, Downlink, Event, Gnb, Message,
    sessions::{failure, listed, without_rates},
};

/// The flows that a gNB can serve, and why it cannot serve the others.
type Sorted = (Vec<QosFlow>, Vec<(Qfi, Cause)>);

/// Checks whether the gNB can do what the SMF asks. Returns the flows that it can serve if there is room, and
/// the others.
fn check(
    session: &DataSession,
    request: &ModifyRequestTransfer,
) -> Result<Sorted, SetupFailureTransfer> {
    let released = request.released.iter().map(|(flow, _)| *flow);
    let ids = (request.flows.iter().map(|flow| flow.id)).chain(released.clone());
    let ids: BTreeSet<_> = ids.gather();
    if ids.len() < request.flows.len() + request.released.len() {
        // Our choice, as for a new session.
        return Err(failure(CauseRadioNetwork::MultipleQosFlowIdInstances));
    }
    let (flows, failed_flows) = without_rates(&request.flows);
    let ambr = request.ambr.or(session.ambr);
    if ambr.is_none() && flows.iter().any(|flow| flow.rates.is_none()) {
        // Our choice, as for a new session (§8.2.1.4). Nobody would know how much this flow may use.
        return Err(failure(CauseRadioNetwork::InvalidQosCombination));
    }
    let released: BTreeSet<_> = released.gather();
    if flows.is_empty() && session.flows.iter().all(|flow| released.contains(&flow.id)) {
        // Our choice too. The SMF releases the session if it wants none of its flows.
        return Err(failure(CauseRadioNetwork::InvalidQosCombination));
    }
    Ok((flows, failed_flows))
}

/// Changes a session, or leaves it as it was (§8.2.3.2 and §8.2.3.4).
fn change(
    session: &mut DataSession,
    request: &ModifyRequestTransfer,
    (flows, failed_flows): Sorted,
) -> Result<ModifyResponseTransfer, SetupFailureTransfer> {
    let has_more = request.ambr.is_some() || !request.released.is_empty();
    if let (Some((_, cause)), true) = (failed_flows.first(), flows.is_empty() && !has_more) {
        // Nothing of the request can be done, so the phone must not hear about it.
        return Err(SetupFailureTransfer {
            cause: *cause,
            diagnostics: None,
        });
    }
    let released = request.released.iter().map(|(flow, _)| *flow);
    let released: BTreeSet<_> = released.gather();
    session.ambr = request.ambr.or(session.ambr);
    for flow in released {
        session.end_flow(flow);
    }
    for new in &flows {
        let earlier = session.flows.iter_mut().find(|flow| flow.id == new.id);
        match earlier {
            Some(flow) => *flow = *new,
            None => session.flows.push(*new),
        }
    }
    Ok(ModifyResponseTransfer {
        flows: flows.iter().map(|flow: &QosFlow| flow.id).collect(),
        failed_flows,
    })
}

impl Gnb {
    /// Takes over what the AMF changed for a phone (§8.3.4.2).
    pub(crate) fn modify_context(
        &mut self,
        request: &UeContextModificationRequest,
        ignored: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_>,
    ) {
        let (amf_ue_id, ran_ue_id) = (request.amf_ue_id, request.ran_ue_id);
        let Some(connection) = self.identify(amf_ue_id, ran_ue_id, ctx) else {
            return;
        };
        // Another gNB that was asked to take the phone knows nothing of this.
        self.sessions_change(connection, ctx);
        let has_left = self.handovers.has_left(ran_ue_id);
        let Some(phone) = connection.phone.filter(|_| !has_left) else {
            let cause = Cause::RadioNetwork(if has_left {
                self.handovers.why_away(ran_ue_id)
            } else {
                // The AMF may not know yet that the phone is gone.
                CauseRadioNetwork::RadioConnectionWithUeLost
            });
            let failure = UeContextModificationFailure {
                amf_ue_id,
                ran_ue_id,
                cause: Some(cause),
                diagnostics: ignored,
            };
            self.send_n2(failure, ctx);
            return;
        };
        if let Some(limit) = request.ue_ambr {
            self.connections.set_limit(ran_ue_id, limit);
            ctx.emit(|| Event::PhoneLimited { phone, limit });
        }
        // §8.3.4.2. If the phone is connected, the response is the single report.
        let state = (request.reports).map(|_| self.rrc_state(ran_ue_id));
        let reports = match (request.reports, state) {
            (Some(InactiveReports::OnceConnected), Some(RrcState::Connected)) => {
                Some(InactiveReports::Stop)
            }
            (reports, _) => reports,
        };
        self.note_assistance(ran_ue_id, request.assistance.as_ref(), reports);
        let response = UeContextModificationResponse {
            amf_ue_id,
            ran_ue_id,
            state,
            location: state.map(|_| self.config.location()),
            diagnostics: ignored,
        };
        self.send_n2(response, ctx);
    }

    /// Changes sessions. Each change succeeds or fails on its own.
    pub(crate) fn modify_sessions(
        &mut self,
        request: PduSessionResourceModifyRequest,
        ignored: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_>,
    ) {
        let (amf_ue_id, ran_ue_id) = (request.amf_ue_id, request.ran_ue_id);
        let Some(connection) = self.identify(amf_ue_id, ran_ue_id, ctx) else {
            return;
        };
        // §8.4.1.2, option 2: a handover through the core goes on. The SMF hears of it and changes the
        // sessions afterwards. If each gave up its own for the other, both could start over for ever.
        let waits = self.handovers.is_preparing_on_n2(ran_ue_id);
        // For the same reason, a gNB that refused the phone is not asked sooner because of a change.
        if self.handovers.on_xn(ran_ue_id).is_some() {
            self.sessions_change(connection, ctx);
        }
        let mut times = BTreeMap::<PduSessionId, u32>::new();
        for wanted in &request.sessions {
            *times.entry(wanted.session).or_default() += 1;
        }
        let (mut modified, mut failed) = (Vec::new(), Vec::new());
        for wanted in request.sessions {
            let session = wanted.session;
            let is_single = times.get(&session) == Some(&1);
            let outcome = match connection.phone {
                // The AMF may not know yet that the phone is gone.
                None => Err(failure(CauseRadioNetwork::RadioConnectionWithUeLost)),
                Some(_) if !is_single => {
                    Err(failure(CauseRadioNetwork::MultiplePduSessionIdInstances))
                }
                Some(_) if waits => Err(failure(self.handovers.why_away(ran_ue_id))),
                Some(phone) => self.modify_session(phone, ran_ue_id, wanted, ctx),
            };
            let (list, transfer) = match outcome {
                Ok(response) => (&mut modified, response.encode()),
                Err(refusal) => {
                    if let Some(phone) = connection.phone {
                        let cause = refusal.cause;
                        ctx.emit(|| Event::SessionNotModified {
                            phone,
                            session,
                            cause,
                        });
                    }
                    (&mut failed, refusal.encode())
                }
            };
            match transfer {
                Ok(transfer) => list.push(SessionItem { session, transfer }),
                Err(error) => ctx.emit(|| Event::Unsendable(error)),
            }
        }
        let response = PduSessionResourceModifyResponse {
            amf_ue_id,
            ran_ue_id,
            modified: listed(modified),
            failed: listed(failed),
            location: Some(self.config.location()),
            diagnostics: ignored,
        };
        self.send_n2(response, ctx);
        self.go_on(ran_ue_id, ctx);
    }

    fn modify_session(
        &mut self,
        phone: NodeId,
        ran_ue_id: RanUeNgapId,
        wanted: SessionToModify,
        ctx: &mut Ctx<'_>,
    ) -> Result<ModifyResponseTransfer, SetupFailureTransfer> {
        let session = wanted.session;
        if self.handovers.has_left(ran_ue_id) {
            // The other gNB knows the session as it was.
            return Err(failure(self.handovers.why_away(ran_ue_id)));
        }
        let unknown = || failure(CauseRadioNetwork::UnknownPduSessionId);
        let data = self.sessions.get(ran_ue_id, session).ok_or_else(unknown)?;
        let request = ModifyRequestTransfer::decode(&wanted.transfer.0)
            .map_err(|error| error.setup_failure())?;
        let (mut flows, mut failed) = check(data, &request)?;
        let place = (ran_ue_id, session, data.slice, data.uplink);
        let released: Vec<_> = request.released.iter().map(|(flow, _)| *flow).collect();
        // If the second gNB of the phone has the session, that one looks for room. It gives a session with a new
        // flow back.
        let is_known = |flow: &QosFlow| data.flows.iter().any(|it| it.id == flow.id);
        let is_there = self.seconds.has_there(ran_ue_id, session) && flows.iter().all(is_known);
        if !is_there {
            failed.extend(self.find_room(place, &mut flows, &released, false, ctx));
        }
        let data = self.sessions.get_mut(ran_ue_id, session);
        let response = change(data.ok_or_else(unknown)?, &request, (flows, failed))?;
        self.seconds.note_change(ran_ue_id, session);
        (self.seconds).note_ended_flows(ran_ue_id, session, &released);
        ctx.emit(|| Event::SessionModified { phone, session });
        if let Some(nas) = wanted.nas {
            ctx.send(phone, Message::Downlink(Downlink::Nas(nas)));
        }
        Ok(response)
    }
}
