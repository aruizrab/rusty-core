//! The data sessions of the connected phones (TS 38.413 §8.2.1 and §8.2.2).

use alloc::{boxed::Box, vec::Vec};
use core::net::Ipv4Addr;

use rusty_core_codec::{
    ngap::{
        Cause, CauseMisc, CauseRadioNetwork, CauseTransport, CriticalityDiagnostics,
        PduSessionResourceNotify, PduSessionResourceReleaseCommand,
        PduSessionResourceReleaseResponse, PduSessionResourceSetupRequest,
        PduSessionResourceSetupResponse, QosFlow, RanUeNgapId, ReleaseCommandTransfer,
        ReleaseResponseTransfer, SessionItem, SessionToSetUp, SetupFailureTransfer,
        SetupRequestTransfer, SetupResponseTransfer, Transfer, Tunnel, TunnelAddress,
    },
    rate::BothWays,
    session::{Ambr, Protected, SecurityPolicy, SessionType},
    xnap,
};
use rusty_core_node::NodeId;
use rusty_core_types::{
    Gather as _, PduSessionId, Qfi, SmallMap, Snssai, Teid,
    collections::{BTreeMap, BTreeSet},
};
use serde::{Deserialize, Serialize};

use crate::{Ctx, Downlink, Event, Gnb, Message, connections::Connection, forwarding::Forwards};

/// What a gNB knows about a data session of a connected phone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataSession {
    /// The slice.
    pub slice: Snssai,
    /// What it carries.
    pub session_type: SessionType,
    /// The end of its tunnel in this gNB, for packets to the phone.
    pub downlink: Teid,
    /// The end in the UPF, for packets from the phone. Its address has an IPv4 part.
    pub uplink: Tunnel,
    /// The most that its flows may use together.
    pub ambr: Option<Ambr>,
    /// How the SMF wants its packets protected on the radio, and how the gNB does it. Absent if the
    /// gNB was not told anything.
    pub security: Option<(SecurityPolicy, Protected)>,
    /// Its flows, at least one.
    pub flows: Vec<QosFlow>,
    /// What there is to know about more flows than the ordinary one. Few sessions have any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub more: Option<Box<MoreFlows>>,
}

/// What a gNB remembers about flows with a guaranteed rate.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoreFlows {
    /// What those with a guaranteed rate used so far of what they may use at most, if the gNB keeps to
    /// that.
    pub(crate) used: SmallMap<Qfi, BothWays>,
}

/// The data sessions of all phones. No two have the same tunnel.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(from = "Saved", into = "Saved")]
pub(crate) struct DataSessions {
    last_tunnel: u32,
    by_phone: BTreeMap<RanUeNgapId, SmallMap<PduSessionId, DataSession>>,
    /// The session of each tunnel.
    tunnels: BTreeMap<Teid, (RanUeNgapId, PduSessionId)>,
    /// Whether there are other sessions or flows than after the last input, or maybe.
    pub(crate) has_changed: bool,
    /// Whether the cell carries something else than after the last input.
    pub(crate) has_other_room: bool,
}

impl DataSession {
    /// What another gNB needs to serve the session, with the flows whose packets this one would
    /// forward.
    pub(crate) fn to_set_up(
        &self,
        session: PduSessionId,
        forwarding: Vec<Qfi>,
    ) -> xnap::SessionToSetUp {
        xnap::SessionToSetUp {
            session,
            slice: self.slice,
            ambr: self.ambr,
            uplink: self.uplink,
            session_type: self.session_type,
            security: self.security.map(|(policy, _)| policy),
            flows: self.flows.clone(),
            forwarding,
        }
    }
}

impl DataSessions {
    /// Gives no number again that was given before a restart.
    pub(crate) const fn count_on_from(&mut self, before: &Self) {
        self.last_tunnel = before.last_tunnel;
    }

    /// The number for a new tunnel, which no other one has. They count up, so that late packets
    /// of an ended session do not reach another one soon. Zero is not allowed (TS 29.281 §5.1).
    pub(crate) fn new_tunnel(&mut self, forwards: &Forwards) -> Teid {
        loop {
            self.last_tunnel = self.last_tunnel.wrapping_add(1);
            let tunnel = Teid(self.last_tunnel);
            let is_used = self.tunnels.contains_key(&tunnel) || forwards.uses(tunnel);
            if tunnel != Teid(0) && !is_used {
                return tunnel;
            }
        }
    }

    pub(crate) fn of(
        &self,
        phone: RanUeNgapId,
    ) -> impl Iterator<Item = (PduSessionId, &DataSession)> {
        let sessions = self.by_phone.get(&phone).into_iter();
        let sessions = sessions.flat_map(SmallMap::iter);
        sessions.map(|(id, session)| (*id, session))
    }

    /// The phone and the session that packets in this tunnel are for.
    pub(crate) fn of_tunnel(&self, tunnel: Teid) -> Option<(RanUeNgapId, PduSessionId)> {
        self.tunnels.get(&tunnel).copied()
    }

    /// The phone and the session whose packets go to this tunnel of a UPF. It looks through all,
    /// because that is rare: only a UPF that lost a session asks for it.
    pub(crate) fn of_uplink(
        &self,
        address: Ipv4Addr,
        tunnel: Teid,
    ) -> Option<(RanUeNgapId, PduSessionId)> {
        let is_it = |uplink: &Tunnel| {
            uplink.teid == tunnel
                && matches!(uplink.address, TunnelAddress::V4(there) | TunnelAddress::Both(there, _) if there == address)
        };
        self.by_phone.iter().find_map(|(phone, sessions)| {
            let (id, _) = sessions
                .iter()
                .find(|(_, session)| is_it(&session.uplink))?;
            Some((*phone, *id))
        })
    }

    pub(crate) fn all(&self) -> impl Iterator<Item = (RanUeNgapId, PduSessionId, &DataSession)> {
        self.by_phone.iter().flat_map(|(phone, sessions)| {
            let sessions = sessions.iter();
            sessions.map(|(id, session)| (*phone, *id, session))
        })
    }

    pub(crate) fn get(&self, phone: RanUeNgapId, id: PduSessionId) -> Option<&DataSession> {
        self.by_phone.get(&phone)?.get(&id)
    }

    pub(crate) fn get_mut(
        &mut self,
        phone: RanUeNgapId,
        id: PduSessionId,
    ) -> Option<&mut DataSession> {
        self.has_changed = true;
        self.by_phone.get_mut(&phone)?.get_mut(&id)
    }

    /// What the flows of a session used so far, with the flows.
    pub(crate) fn more_flows(
        &mut self,
        phone: RanUeNgapId,
        id: PduSessionId,
    ) -> Option<(&[QosFlow], &mut Option<Box<MoreFlows>>)> {
        let session = self.by_phone.get_mut(&phone)?.get_mut(&id)?;
        Some((&session.flows, &mut session.more))
    }

    fn insert(&mut self, phone: RanUeNgapId, id: PduSessionId, session: DataSession) {
        self.has_changed = true;
        self.tunnels.insert(session.downlink, (phone, id));
        self.by_phone.entry(phone).or_default().insert(id, session);
    }

    /// The UPF should send the packets for the phone in another tunnel of this gNB.
    pub(crate) fn change_downlink(&mut self, phone: RanUeNgapId, id: PduSessionId, downlink: Teid) {
        let sessions = self.by_phone.get_mut(&phone);
        if let Some(session) = sessions.and_then(|sessions| sessions.get_mut(&id)) {
            self.tunnels.remove(&session.downlink);
            self.tunnels.insert(downlink, (phone, id));
            session.downlink = downlink;
        }
    }

    /// The UPF gets the packets of the phone somewhere else now.
    pub(crate) fn change_uplink(&mut self, phone: RanUeNgapId, id: PduSessionId, uplink: Tunnel) {
        let sessions = self.by_phone.get_mut(&phone);
        if let Some(session) = sessions.and_then(|sessions| sessions.get_mut(&id)) {
            session.uplink = uplink;
        }
    }

    /// Returns whether the phone had the session.
    pub(crate) fn remove(&mut self, phone: RanUeNgapId, id: PduSessionId) -> bool {
        let Some(sessions) = self.by_phone.get_mut(&phone) else {
            return false;
        };
        let removed = sessions.remove(&id);
        self.has_changed = true;
        if sessions.is_empty() {
            self.by_phone.remove(&phone);
        }
        if let Some(session) = &removed {
            self.tunnels.remove(&session.downlink);
        }
        removed.is_some()
    }

    /// Removes all sessions of a phone, and returns which it had.
    pub(crate) fn remove_all(&mut self, phone: RanUeNgapId) -> Vec<PduSessionId> {
        let sessions = self.by_phone.remove(&phone).unwrap_or_default();
        self.has_changed = true;
        for session in sessions.values() {
            self.tunnels.remove(&session.downlink);
        }
        sessions.keys().copied().collect()
    }
}

/// What is saved of [`DataSessions`]. The rest follows from it.
#[derive(Serialize, Deserialize)]
struct Saved {
    last_tunnel: u32,
    sessions: Vec<(RanUeNgapId, PduSessionId, DataSession)>,
}

impl From<DataSessions> for Saved {
    fn from(all: DataSessions) -> Self {
        let sessions = all.by_phone.into_iter().flat_map(|(phone, sessions)| {
            let named = move |(id, session)| (phone, id, session);
            sessions.into_iter().map(named)
        });
        Self {
            last_tunnel: all.last_tunnel,
            sessions: sessions.collect(),
        }
    }
}

impl From<Saved> for DataSessions {
    fn from(saved: Saved) -> Self {
        let mut all = Self {
            last_tunnel: saved.last_tunnel,
            ..Self::default()
        };
        for (phone, id, session) in saved.sessions {
            all.insert(phone, id, session);
        }
        all
    }
}

/// A session that has a tunnel now, and what to tell the SMF about it.
pub(crate) struct Admitted {
    pub(crate) downlink: Tunnel,
    pub(crate) flows: Vec<Qfi>,
    pub(crate) failed_flows: Vec<(Qfi, Cause)>,
    pub(crate) protected: Option<Protected>,
}

/// A session that the gNB can serve.
struct Accepted {
    request: SetupRequestTransfer,
    flows: Vec<QosFlow>,
    failed_flows: Vec<(Qfi, Cause)>,
}

pub(crate) const fn failure(cause: CauseRadioNetwork) -> SetupFailureTransfer {
    SetupFailureTransfer {
        cause: Cause::RadioNetwork(cause),
        diagnostics: None,
    }
}

/// Why a session does not work if the gNB cannot send to the UPF, or that one has lost it.
pub(crate) const NO_WAY: Cause = Cause::Transport(CauseTransport::TransportResourceUnavailable);

const fn no_way() -> SetupFailureTransfer {
    SetupFailureTransfer {
        cause: NO_WAY,
        diagnostics: None,
    }
}

/// Checks whether the gNB can do what the SMF asks (§8.2.1.4). The clause leaves the
/// causes to us.
fn check(request: SetupRequestTransfer) -> Result<Accepted, SetupFailureTransfer> {
    if matches!(request.uplink.address, TunnelAddress::V6(_)) {
        // This gNB only has an IPv4 address.
        return Err(no_way());
    }
    let ids: BTreeSet<_> = request.flows.iter().map(|flow| flow.id).gather();
    if ids.len() < request.flows.len() {
        // Our choice. The specification does not say what happens then.
        return Err(failure(CauseRadioNetwork::MultipleQosFlowIdInstances));
    }
    let (flows, failed_flows) = without_rates(&request.flows);
    // Only flows without a guaranteed rate need to know how much they may use together (§8.2.1.4).
    let needs_ambr = flows.iter().any(|flow| flow.rates.is_none());
    if flows.is_empty() || (needs_ambr && request.ambr.is_none()) {
        return Err(failure(CauseRadioNetwork::InvalidQosCombination));
    }
    Ok(Accepted {
        request,
        flows,
        failed_flows,
    })
}

/// Whether a flow does not say its guaranteed rate, although it has one.
const fn lacks_rate(flow: &QosFlow) -> bool {
    flow.five_qi.has_guaranteed_rate() && flow.rates.is_none()
}

/// Splits flows into those that the gNB can serve, and those that it cannot and why. A flow
/// with a guaranteed rate that does not say which cannot be served (§8.2.1.4 and §8.2.3.4).
pub(crate) fn without_rates(flows: &[QosFlow]) -> (Vec<QosFlow>, Vec<(Qfi, Cause)>) {
    let (failed, mut flows): (Vec<_>, Vec<_>) = (flows.iter().copied()).partition(lacks_rate);
    // The gNB keeps them for each phone. Most have one, and a vector makes room for four.
    flows.shrink_to_fit();
    let cause = Cause::RadioNetwork(CauseRadioNetwork::InvalidQosCombination);
    (flows, failed.iter().map(|flow| (flow.id, cause)).collect())
}

/// Lists are absent when there is nothing in them.
pub(crate) fn listed(items: Vec<SessionItem>) -> Option<Vec<SessionItem>> {
    (!items.is_empty()).then_some(items)
}

impl Gnb {
    /// Sets up sessions (§8.2.1.2). Each one succeeds or fails on its own.
    pub(crate) fn set_up_sessions(
        &mut self,
        request: PduSessionResourceSetupRequest,
        ignored: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_>,
    ) {
        let (amf_ue_id, ran_ue_id) = (request.amf_ue_id, request.ran_ue_id);
        let Some(connection) = self.identify(amf_ue_id, ran_ue_id, ctx) else {
            return;
        };
        self.sessions_change(connection, ctx);
        if let Some(limit) = request.ue_ambr {
            self.connections.set_limit(ran_ue_id, limit);
        }
        // The phone gets this one also if no session can be set up.
        if let Some(nas) = request.nas {
            self.send_nas(connection, nas, ctx);
        }
        let mut times = BTreeMap::<PduSessionId, u32>::new();
        for wanted in &request.sessions {
            *times.entry(wanted.session).or_default() += 1;
        }
        let (mut set_up, mut failed) = (Vec::new(), Vec::new());
        for wanted in request.sessions {
            let session = wanted.session;
            let is_single = times.get(&session) == Some(&1);
            let outcome = match connection.phone {
                // The AMF may not know yet that the phone is gone.
                None => Err(failure(CauseRadioNetwork::RadioConnectionWithUeLost)),
                Some(_) if self.handovers.has_left(ran_ue_id) => {
                    Err(failure(self.handovers.why_away(ran_ue_id)))
                }
                // The AMF will end the connection, and with it all that is not done by then. So the phone must not
                // take this session for its own.
                Some(_) if self.goodbye.is_some() => Err(SetupFailureTransfer {
                    cause: Cause::Misc(CauseMisc::OmIntervention),
                    diagnostics: None,
                }),
                Some(_) if !is_single || self.sessions.get(ran_ue_id, session).is_some() => {
                    Err(failure(CauseRadioNetwork::MultiplePduSessionIdInstances))
                }
                Some(phone) => self.set_up_session(phone, ran_ue_id, wanted, ctx),
            };
            let (list, transfer) = match outcome {
                Ok(response) => (&mut set_up, response.encode()),
                Err(refusal) => {
                    if let Some(phone) = connection.phone {
                        let cause = refusal.cause;
                        if cause == NO_WAY {
                            self.out_of_reach.insert(phone);
                        }
                        ctx.emit(|| Event::SessionNotSetUp {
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
        let response = PduSessionResourceSetupResponse {
            amf_ue_id,
            ran_ue_id,
            set_up: listed(set_up),
            failed: listed(failed),
            diagnostics: ignored,
        };
        self.send_n2(response, ctx);
    }

    fn set_up_session(
        &mut self,
        phone: NodeId,
        ran_ue_id: RanUeNgapId,
        wanted: SessionToSetUp,
        ctx: &mut Ctx<'_>,
    ) -> Result<SetupResponseTransfer, SetupFailureTransfer> {
        let session = wanted.session;
        let admitted =
            self.admit_transfer(ran_ue_id, session, wanted.slice, &wanted.transfer, ctx)?;
        self.tell_set_up(phone, ran_ue_id, session, ctx);
        let downlink = (wanted.nas).map_or(Downlink::SessionReady { session }, Downlink::Nas);
        ctx.send(phone, Message::Downlink(downlink));
        Ok(SetupResponseTransfer {
            downlink: admitted.downlink,
            flows: admitted.flows,
            failed_flows: admitted.failed_flows,
            protected: admitted.protected,
        })
    }

    pub(crate) fn tell_set_up(
        &self,
        phone: NodeId,
        ran_ue_id: RanUeNgapId,
        session: PduSessionId,
        ctx: &mut Ctx<'_>,
    ) {
        let security = self.sessions.get(ran_ue_id, session);
        let security = security.and_then(|data| data.security);
        ctx.emit(|| Event::SessionSetUp {
            phone,
            session,
            wanted: security.map(|(policy, _)| policy.wanted),
            protected: security.map(|(_, protected)| protected),
        });
    }

    /// The same as [`Self::admit`], with what the SMF sent.
    pub(crate) fn admit_transfer(
        &mut self,
        ran_ue_id: RanUeNgapId,
        session: PduSessionId,
        slice: Snssai,
        transfer: &Transfer,
        ctx: &mut Ctx<'_>,
    ) -> Result<Admitted, SetupFailureTransfer> {
        let request = SetupRequestTransfer::decode(&transfer.0);
        let request = request.map_err(|error| error.setup_failure())?;
        self.admit((ran_ue_id, session, slice), request, false, ctx)
    }

    /// The end of a tunnel in this gNB.
    pub(crate) const fn tunnel_to(&self, teid: Teid) -> Tunnel {
        Tunnel {
            address: TunnelAddress::V4(self.config.n3_address),
            teid,
        }
    }

    /// Sets up a session that the phone does not have here, if the gNB can do what the SMF asks. If it
    /// `needs_all`, that includes room for each of its flows.
    pub(crate) fn admit(
        &mut self,
        (ran_ue_id, session, slice): (RanUeNgapId, PduSessionId, Snssai),
        wanted: SetupRequestTransfer,
        needs_all: bool,
        ctx: &mut Ctx<'_>,
    ) -> Result<Admitted, SetupFailureTransfer> {
        let Accepted {
            request,
            mut flows,
            mut failed_flows,
        } = check(wanted)?;
        self.upf_at(request.uplink.address).ok_or_else(no_way)?;
        let security = request.security.map(|policy| {
            let protected = self.config.protect(policy).map_err(failure)?;
            Ok((policy, protected))
        });
        let security = security.transpose()?;
        let place = (ran_ue_id, session, slice, request.uplink);
        let no_room = self.find_room(place, &mut flows, &[], needs_all, ctx);
        failed_flows.extend(no_room);
        if flows.is_empty() {
            return Err(failure(CauseRadioNetwork::RadioResourcesNotAvailable));
        }
        let downlink = self.sessions.new_tunnel(&self.forwards);
        let data = DataSession {
            slice,
            session_type: request.session_type,
            downlink,
            uplink: request.uplink,
            ambr: request.ambr,
            security,
            flows,
            more: None,
        };
        let admitted = Admitted {
            downlink: self.tunnel_to(downlink),
            flows: data.flows.iter().map(|flow| flow.id).collect(),
            failed_flows,
            protected: data.report(),
        };
        self.sessions.insert(ran_ue_id, session, data);
        Ok(admitted)
    }

    /// Lets a session go that is of no use any more, and tells the phone and the core (§8.2.4.2).
    pub(crate) fn let_go(
        &mut self,
        connection: Connection,
        session: PduSessionId,
        cause: Cause,
        ctx: &mut Ctx<'_>,
    ) {
        // Otherwise the phone is gone or not there yet.
        let (Some(phone), Some(amf_ue_id)) = (connection.phone, connection.amf_id) else {
            return;
        };
        self.sessions_change(connection, ctx);
        self.remove_session(connection.ran_id, session, false, ctx);
        ctx.emit(|| Event::SessionReleased { phone, session });
        // A phone that rests finds out when it uses the session.
        if !self.rests.has(connection.ran_id) {
            let released = Downlink::SessionReleased { session };
            ctx.send(phone, Message::Downlink(released));
        }
        match (ReleaseCommandTransfer { cause }).encode() {
            Ok(transfer) => {
                let notify = PduSessionResourceNotify {
                    amf_ue_id,
                    ran_ue_id: connection.ran_id,
                    notified: None,
                    released: listed([SessionItem { session, transfer }].into()),
                    location: Some(self.config.location()),
                };
                self.send_n2(notify, ctx);
            }
            Err(error) => ctx.emit(|| Event::Unsendable(error)),
        }
        self.go_on(connection.ran_id, ctx);
    }

    /// Releases sessions (§8.2.2.2). It confirms those that it does not have as well,
    /// because the clause has no other answer and the outcome is the same.
    ///
    /// If the phone has left and does not get the message for it, the AMF hears only that. It asks the
    /// new gNB, which has the sessions now (TS 23.502 §4.9.1.2.1).
    pub(crate) fn release_sessions(
        &mut self,
        command: PduSessionResourceReleaseCommand,
        ignored: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_>,
    ) {
        let (amf_ue_id, ran_ue_id) = (command.amf_ue_id, command.ran_ue_id);
        let Some(connection) = self.identify(amf_ue_id, ran_ue_id, ctx) else {
            return;
        };
        self.sessions_change(connection, ctx);
        let is_told = command.nas.is_some();
        if let Some(nas) = command.nas {
            self.send_nas(connection, nas, ctx);
            if self.handovers.has_left(ran_ue_id) {
                let ids = (Some(amf_ue_id), Some(ran_ue_id));
                return self.report_ignored(ids, ignored, ctx);
            }
        }
        // One that is named twice is released and confirmed once (§8.2.2.4).
        let sessions: BTreeSet<_> = command.sessions.iter().map(|item| item.session).gather();
        if let Some((_, lost)) = self.connections.lost(ran_ue_id) {
            lost.sessions.retain(|session| !sessions.contains(session));
        }
        let mut released = Vec::new();
        for session in sessions {
            let was_there = self.remove_session(ran_ue_id, session, false, ctx);
            if let (true, Some(phone)) = (was_there, connection.phone) {
                ctx.emit(|| Event::SessionReleased { phone, session });
                if !is_told {
                    let released = Downlink::SessionReleased { session };
                    ctx.send(phone, Message::Downlink(released));
                }
            }
            match ReleaseResponseTransfer.encode() {
                Ok(transfer) => released.push(SessionItem { session, transfer }),
                Err(error) => ctx.emit(|| Event::Unsendable(error)),
            }
        }
        let response = PduSessionResourceReleaseResponse {
            amf_ue_id,
            ran_ue_id,
            released: listed(released),
            location: Some(self.config.location()),
            diagnostics: ignored,
        };
        self.send_n2(response, ctx);
        self.go_on(ran_ue_id, ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tunnels_wrap_around_and_skip_zero_and_those_in_use() {
        let mut sessions = DataSessions::default();
        assert_eq!(sessions.new_tunnel(&Forwards::default()), Teid(1));
        let used = (RanUeNgapId(0), PduSessionId::new(1).unwrap());
        sessions.tunnels.insert(Teid(1), used);
        sessions.last_tunnel = u32::MAX - 1;
        assert_eq!(sessions.new_tunnel(&Forwards::default()), Teid(u32::MAX));
        assert_eq!(sessions.new_tunnel(&Forwards::default()), Teid(2));
    }
}
