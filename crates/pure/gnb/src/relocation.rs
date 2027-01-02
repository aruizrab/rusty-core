//! A phone that rested comes back at another gNB, which gets what the last one knows of it (TS 23.502
//! §4.8.2.2, TS 38.423 §8.2.4 to §8.2.6).
//!
//! The new gNB finds the last one by the identity of the phone, and asks it over Xn. The identity has only a
//! part of the number of the gNB, so several can fit. They are asked one after the other. The last one checks that
//! it is the phone, and hands it over as in a handover: the new one switches the path at the AMF and says
//! when the phone is not needed any more. What waits for the phone at the last gNB follows it.
//!
//! What comes to the last gNB while the phone still rests has it call the phone in the whole area.

use alloc::vec::Vec;
use core::{
    ops::Bound::{Excluded, Unbounded},
    time::Duration,
};

use rusty_core_codec::{
    gtpu::Packet,
    ngap::{CriticalityDiagnostics, RanUeNgapId},
    rrc::{self, InactiveRnti},
    traffic::TunnelDatagram,
    xnap::{
        AddressForSession, AnyCell, CalledArea, CalledPhone, Cause, CauseRadioNetwork, RanPaging,
        RestedContext, RestedPhone, ResumeCode, RetrieveUeContextFailure, RetrieveUeContextRequest,
        RetrieveUeContextResponse, UeXnapId, XnUAddressIndication,
    },
};
use rusty_core_crypto::key::KGnb;
use rusty_core_node::{NodeId, TimerId};
use rusty_core_types::PduSessionId;
use serde::{Deserialize, Serialize};

use crate::{
    Ctx, DEFAULT_DRX, Downlink, Event, Gnb, Message, Neighbor, ReleaseReason, ResumeCause, Timer,
    cell_identity,
    connections::Connection,
    context::Context,
    forwarding::amount_in,
    handover::Stage,
    rest::MAX_PACKETS,
    xn::send_xn,
    xn_handover::{FromXn, OnXn, target_id},
};

/// How long the other gNBs may take to say what they know of a phone. Our choice: less than the 2 s for which the
/// phone waits (T319), so that it hears in time that it has to connect anew.
const FETCH_TIMEOUT: Duration = Duration::from_secs(1);

/// A phone wants to come back here, and another gNB was asked about it.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) struct Fetch {
    phone: NodeId,
    identity: InactiveRnti,
    code: [u8; 2],
    /// Which one is asked now.
    gnb: NodeId,
    cause: ResumeCause,
    timer: TimerId,
}

/// A packet for this session. Its tunnel can change meanwhile.
pub(crate) type Waiting = (PduSessionId, TunnelDatagram);

/// Refuses a request about a phone.
fn refuse(
    gnb: NodeId,
    target_id: UeXnapId,
    diagnostics: Option<CriticalityDiagnostics>,
    ctx: &mut Ctx<'_>,
) {
    let failure = RetrieveUeContextFailure {
        target_id,
        cause: Some(Cause::RadioNetwork(CauseRadioNetwork::UeContextIdNotKnown)),
        diagnostics,
    };
    send_xn(gnb, failure, ctx);
}

/// What the new gNB does.
impl Gnb {
    /// A phone that rested somewhere else wants to come back here. Asks its last gNB about it (TS 38.423
    /// §8.2.4.2). Returns whether that was possible. If there is no room here, the phone learns that when it
    /// connects anew.
    pub(crate) fn fetch(
        &mut self,
        phone: NodeId,
        identity: InactiveRnti,
        (cause, code): (ResumeCause, Option<[u8; 2]>),
        ctx: &mut Ctx<'_>,
    ) -> bool {
        if self.rests.fetches.values().any(|it| it.phone == phone) {
            // The request came twice.
            return true;
        }
        let (Some(gnb), Some(code)) = (self.last_gnb(identity, None), code) else {
            return false;
        };
        let goes_first = cause == ResumeCause::Called;
        if !self.takes_phones() || !(goes_first || self.finds_room(ctx)) {
            return false;
        }
        let id = self.connections.reserve();
        self.connections.hold(id);
        let fetch = Fetch {
            phone,
            identity,
            code,
            gnb,
            cause,
            timer: ctx.set_timer(FETCH_TIMEOUT, Timer::Fetch(id)),
        };
        self.ask(id, fetch, ctx);
        true
    }

    /// The next gNB after this one at which a phone with this identity can have rested.
    fn last_gnb(&self, identity: InactiveRnti, after: Option<NodeId>) -> Option<NodeId> {
        let start = after.map_or(Unbounded, Excluded);
        let mut neighbors = self.config.neighbors.range((start, Unbounded));
        neighbors
            .find(|(gnb, it)| identity.is_of(it.id.value()) && self.links.is_up(**gnb))
            .map(|(&gnb, _)| gnb)
    }

    /// Asks a gNB about a phone.
    fn ask(&mut self, id: RanUeNgapId, fetch: Fetch, ctx: &mut Ctx<'_>) {
        let Fetch { phone, gnb, .. } = fetch;
        let request = RetrieveUeContextRequest {
            target_id: target_id(id),
            phone: RestedPhone {
                identity: fetch.identity,
                c_rnti: rrc::c_rnti(id.0),
                pci: self.config.cell.pci,
            },
            code: ResumeCode(fetch.code),
            cell: AnyCell(self.config.location().cell),
        };
        send_xn(gnb, request, ctx);
        self.rests.fetches.insert(id, fetch);
        ctx.emit(|| Event::RestingPhoneWanted { phone, from: gnb });
    }

    /// The phone does not wait for the answer of its last gNB any more.
    pub(crate) fn stop_fetching(&mut self, phone: NodeId, ctx: &mut Ctx<'_>) {
        let mut fetches = self.rests.fetches.iter();
        if let Some((&id, _)) = fetches.find(|(_, it)| it.phone == phone) {
            self.end_fetch(id, ctx);
        }
    }

    fn end_fetch(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) -> Option<Fetch> {
        let fetch = self.rests.fetches.remove(&id)?;
        ctx.cancel_timer(fetch.timer);
        self.connections.let_go(id);
        Some(fetch)
    }

    /// What the answer of this gNB with this number is about.
    fn answered(
        &self,
        gnb: NodeId,
        UeXnapId(number): UeXnapId,
        ctx: &mut Ctx<'_>,
    ) -> Option<(RanUeNgapId, Fetch)> {
        let id = RanUeNgapId(number);
        let fetch = self.rests.fetches.get(&id).filter(|it| it.gnb == gnb);
        if fetch.is_none() {
            ctx.emit(|| Event::Unexpected { from: gnb });
        }
        Some((id, *fetch?))
    }

    /// The last gNB of a phone did not answer in time. Another one that fits is not asked then, because the
    /// phone does not wait much longer.
    pub(crate) fn fetch_expired(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) {
        if let Some(fetch) = self.end_fetch(id, ctx) {
            cannot_resume(fetch.phone, ctx);
        }
    }

    /// A gNB does not know a phone (TS 38.423 §8.2.4.3). Another one may.
    pub(crate) fn not_fetched(
        &mut self,
        gnb: NodeId,
        failure: &RetrieveUeContextFailure,
        ctx: &mut Ctx<'_>,
    ) {
        let Some((id, mut fetch)) = self.answered(gnb, failure.target_id, ctx) else {
            return;
        };
        if let Some(next) = self.last_gnb(fetch.identity, Some(gnb)) {
            fetch.gnb = next;
            self.ask(id, fetch, ctx);
        } else {
            self.end_fetch(id, ctx);
            cannot_resume(fetch.phone, ctx);
        }
    }

    /// The last gNB of a phone says what it knows of it. If nothing speaks against it, the phone is here from
    /// now on (TS 38.300 §9.2.2.4.1). If this gNB cannot serve it, the phone connects anew, and the last gNB
    /// finds that out by itself.
    pub(crate) fn fetched(
        &mut self,
        gnb: NodeId,
        response: RetrieveUeContextResponse,
        ctx: &mut Ctx<'_>,
    ) {
        let source_id = response.source_id;
        let Some((id, fetch)) = self.answered(gnb, response.target_id, ctx) else {
            return;
        };
        self.end_fetch(id, ctx);
        let phone = fetch.phone;
        let Some((sessions, refused)) = self.take_rested(id, &fetch, response, ctx) else {
            cannot_resume(phone, ctx);
            return;
        };
        ctx.send(phone, Message::Downlink(Downlink::Resumed));
        for session in refused {
            let released = Downlink::SessionReleased { session };
            ctx.send(phone, Message::Downlink(released));
        }
        let cause = fetch.cause;
        ctx.emit(|| Event::PhoneResumed {
            phone,
            cause,
            from: Some(gnb),
        });
        for it in &sessions {
            self.tell_set_up(phone, id, it.session, ctx);
        }
        // First of all, so that the packets which wait there come before others.
        let addresses = XnUAddressIndication {
            target_id: target_id(id),
            source_id,
            sessions,
        };
        send_xn(gnb, addresses, ctx);
        self.request_switch(id, ctx);
        self.use_connection(id, ctx);
    }

    /// Takes over a phone that is here already. Returns where the packets for its sessions should go, and the
    /// sessions that this gNB cannot serve. If there is no other, or something else speaks against it, returns
    /// `None`.
    fn take_rested(
        &mut self,
        id: RanUeNgapId,
        fetch: &Fetch,
        response: RetrieveUeContextResponse,
        ctx: &mut Ctx<'_>,
    ) -> Option<(Vec<AddressForSession>, Vec<PduSessionId>)> {
        let RestedContext(context) = response.context;
        let is_possible = self.takes_phones()
            && self.links.belongs_to_group_of(&response.guami)
            && self.may_expect(context.amf_ue_id, fetch.gnb);
        if !is_possible {
            return None;
        }
        (self.connections.in_slices).set(id, context.slice_rates.as_ref());
        let (admitted, refused) = self.take_sessions(id, context.sessions, false, ctx);
        if admitted.is_empty() {
            self.connections.in_slices.forget(id);
            return None;
        }
        self.end_earlier_try(context.amf_ue_id, ctx);
        self.lose(fetch.phone, ReleaseReason::Reconnected, ctx);
        self.leave_phone(fetch.phone, CauseRadioNetwork::MnMobility, ctx);
        let can_use_two = rrc::can_use_two(&context.rrc.0);
        (self.connections).expect(id, context.amf_ue_id, context.ambr, can_use_two, ctx.now());
        self.connections.is_here(id, fetch.phone);
        let kept = Context::new(
            response.guami,
            context.security_capabilities,
            KGnb::from_bytes(*context.key.as_bytes()),
            context.chaining_count,
        );
        self.handovers.contexts.insert(id, kept);
        let (refused, failed): (Vec<_>, Vec<_>) = refused.into_iter().unzip();
        let from = FromXn {
            gnb: fetch.gnb,
            source_id: response.source_id,
            failed: failed.into_iter().flatten().collect(),
            switch: None,
            rests_on: (fetch.cause == ResumeCause::Update).then(|| ctx.now()),
        };
        self.handovers.from_xn.insert(id, from);
        let sessions = admitted.into_iter().map(|it| AddressForSession {
            session: it.session,
            forwarding: it.forwarding,
        });
        let refused = refused.into_iter().map(|it| it.session).collect();
        Some((sessions.collect(), refused))
    }

    /// Another gNB looks for a phone that rests, which may be in this cell (TS 38.423 §8.2.5.2).
    pub(crate) fn call_visitor(&self, page: &RanPaging, ctx: &mut Ctx<'_>) {
        let here = self.config.location();
        let is_here = page.area.plmn == here.cell_plmn && page.area.cells.contains(&here.cell);
        let Some(CalledPhone(identity)) = page.phone.filter(|_| is_here) else {
            return;
        };
        let any = (identity, NodeId::new(0, 0))..=(identity, NodeId::new(u32::MAX, u32::MAX));
        for &(_, phone) in self.rests.visitors.range(any) {
            ctx.send(phone, Message::Downlink(Downlink::CallResting(identity)));
            ctx.emit(|| Event::RestingPhoneCalled { phone });
        }
    }
}

/// What the last gNB does.
impl Gnb {
    /// The other gNBs that a phone which rests can go to without a word: those that this one can ask to call
    /// it, in the area where the phone is registered (TS 38.300 §9.2.2.3). The specification leaves the choice
    /// to the gNB.
    pub(crate) fn rest_area(&self, id: RanUeNgapId) -> Vec<NodeId> {
        let assistance = self.rests.assistance(id);
        let areas = assistance.map_or(&[][..], |it| &it.areas);
        let neighbors = self.config.neighbors.iter();
        let usable = neighbors
            .filter(|(gnb, it)| self.links.is_up(**gnb) && areas.contains(&it.target().tai));
        // This cell belongs to the area too.
        let others = usable.take(CalledArea::MAX_CELLS - 1);
        others.map(|(gnb, _)| *gnb).collect()
    }

    /// Has the other gNBs of its area call a phone too (TS 38.423 §8.2.5.2).
    pub(crate) fn call_in_area(&self, id: RanUeNgapId, identity: InactiveRnti, ctx: &mut Ctx<'_>) {
        let gnbs = self.rest_area(id);
        let Some(assistance) = self.rests.assistance(id).filter(|_| !gnbs.is_empty()) else {
            return;
        };
        let neighbors = gnbs
            .iter()
            .filter_map(|gnb| Some(cell_identity(self.config.neighbors.get(gnb)?.id)));
        let own = self.config.location().cell;
        let page = RanPaging {
            index: assistance.index,
            phone: Some(CalledPhone(identity)),
            // The page has to say one, which the AMF only gives if the phone wants its own.
            drx: Some(assistance.drx.unwrap_or(DEFAULT_DRX)),
            area: CalledArea {
                plmn: self.config.plmn,
                cells: core::iter::once(own).chain(neighbors).collect(),
            },
        };
        for gnb in gnbs {
            send_xn(gnb, page.clone(), ctx);
        }
    }

    /// The phone that another gNB asks for, if it rests here and proves who it is (TS 33.501 §6.8.2.1.3).
    fn who_rests(
        &self,
        neighbor: &Neighbor,
        request: &RetrieveUeContextRequest,
    ) -> Option<Connection> {
        let AnyCell(cell) = request.cell;
        let identity = request.phone.identity;
        if cell != cell_identity(neighbor.id) || !identity.is_of(self.config.id.value()) {
            return None;
        }
        // The identity only has the last bits of the number.
        let mut ids = self.rests.with_last_bits(identity.phone());
        let id = ids.find(|id| {
            let context = self.handovers.contexts.get(id);
            context.is_some_and(|context| {
                context.proves(self.config.cell.pci, cell, identity, request.code.0)
            })
        })?;
        // Its last session may be gone since it rests. Then there is nothing to go on with.
        let has_session = self.sessions.of(id).next().is_some();
        self.connections.of_ran_id(id).filter(|_| has_session)
    }

    /// A phone that rests here wants to come back at another gNB, which gets what it needs for that
    /// (TS 38.423 §8.2.4.2).
    pub(crate) fn give_away(
        &mut self,
        gnb: NodeId,
        request: &RetrieveUeContextRequest,
        ignored: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_>,
    ) {
        let target_id = request.target_id;
        let neighbor = self.config.neighbors.get(&gnb);
        let neighbor = neighbor.filter(|_| self.links.is_up(gnb));
        let asked = neighbor.and_then(|it| Some((it, self.who_rests(it, request)?)));
        let known = asked.and_then(|(neighbor, connection)| {
            Some((connection, self.context_for(connection, neighbor)?))
        });
        let Some((connection, (guami, context))) = known else {
            refuse(gnb, target_id, ignored, ctx);
            return;
        };
        let id = connection.ran_id;
        let source_id = self.new_xnap_id();
        let response = RetrieveUeContextResponse {
            target_id,
            source_id,
            guami,
            context: RestedContext(context),
            diagnostics: ignored,
        };
        if !send_xn(gnb, response, ctx) {
            // The other gNB does not wait for long.
            return;
        }
        let xn = OnXn {
            to: gnb,
            source_id,
            target_id: Some(target_id),
            is_fetched: true,
        };
        self.handovers.ask(id, xn, ctx);
        self.handovers.enter(id, Stage::Left, ctx);
        if let Some(phone) = connection.phone {
            ctx.emit(|| Event::RestingPhoneGone { phone, to: gnb });
        }
        let packets = self.stop_waiting(id, ctx);
        // The other gNB says now where it wants them.
        self.rests.leaving.insert(id, packets);
    }

    /// Keeps a packet for a phone whose new gNB has not said yet where it wants it. Returns whether it does.
    pub(crate) fn keeps_for_new_gnb(
        &mut self,
        id: RanUeNgapId,
        session: PduSessionId,
        datagram: &TunnelDatagram,
    ) -> bool {
        let leaving = self.rests.leaving.get_mut(&id);
        let Some(packets) = leaving.filter(|it| it.len() < MAX_PACKETS) else {
            return false;
        };
        packets.push((session, datagram.clone()));
        true
    }

    /// The new gNB of a phone says where it wants the packets that still come here (TS 38.423 §8.2.6.2).
    pub(crate) fn follow(
        &mut self,
        gnb: NodeId,
        addresses: &XnUAddressIndication,
        ctx: &mut Ctx<'_>,
    ) {
        let asked = self.handovers.asked_for(gnb, addresses.source_id);
        let asked = asked.filter(|(_, xn)| xn.target_id == Some(addresses.target_id));
        let leaving = asked.and_then(|(id, _)| Some((id, self.rests.leaving.remove(&id)?)));
        let Some((id, packets)) = leaving else {
            ctx.emit(|| Event::Unexpected { from: gnb });
            return;
        };
        if let Some(phone) = self.connections.of_ran_id(id).and_then(|it| it.phone) {
            let wanted = addresses.sessions.iter();
            let wanted = wanted.map(|it| (it.session, it.forwarding.as_ref()));
            self.forward_to(gnb, phone, id, &wanted.collect::<Vec<_>>());
        }
        self.resend(id, packets, ctx);
    }

    /// The connection of a phone ends before its new gNB has said where it wants the packets.
    pub(crate) fn lose_leaving(&mut self, connection: Connection, ctx: &mut Ctx<'_>) {
        let packets = self.rests.leaving.remove(&connection.ran_id);
        for (_, datagram) in packets.into_iter().flatten() {
            self.lose_between_gnbs(connection.phone, amount_in(&datagram), ctx);
        }
    }

    /// Goes on with packets that had to wait.
    pub(crate) fn resend(&mut self, id: RanUeNgapId, packets: Vec<Waiting>, ctx: &mut Ctx<'_>) {
        for (session, datagram) in packets {
            let tunnel = self.sessions.get(id, session).map(|data| data.downlink);
            // It was read before.
            if let Some((tunnel, packet)) = tunnel.zip(Packet::decode(&datagram.octets).ok()) {
                self.receive_for_phone(tunnel, &packet, &datagram, ctx);
            }
        }
    }
}

/// The phone has to connect anew.
pub(crate) fn cannot_resume(phone: NodeId, ctx: &mut Ctx<'_>) {
    ctx.send(phone, Message::Downlink(Downlink::CannotResume));
    ctx.emit(|| Event::PhoneNotResumed { phone });
}
