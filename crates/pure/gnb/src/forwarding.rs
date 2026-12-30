//! Passes the packets on that still reach the old gNB of a phone, to the new one (TS 38.300
//! §9.2.3.2.3). They go over Xn if the two arranged the handover there, or else through the UPF
//! (TS 23.502 §4.9.1.3.3, step 3b).
//!
//! The new gNB says where it wants them, with one tunnel for each session. It gives the phone what
//! comes there first, and only then what comes from the UPF, so that all packets stay in order.
//! An end marker says that no more come from the old gNB.

use alloc::{
    collections::{BTreeMap, VecDeque},
    vec::Vec,
};
use core::time::Duration;

use rusty_core_codec::{
    gtpu::{self, Packet, PduSessionContainer},
    ngap::{HandoverCommandTransfer, RanUeNgapId, SessionItem, Tunnel, TunnelAddress},
    traffic::{Amount, Example, TunnelDatagram, amount_of},
    xnap::{AdmittedSession, Forwarding},
};
use rusty_core_node::{NodeId, TimerId};
use rusty_core_types::{PduSessionId, Qfi, Teid};
use serde::{Deserialize, Serialize};

use crate::{
    Ctx, DropReason, Event, Gnb, HandoverPath, Timer,
    user_plane::{Link, Sender},
};

/// How long the old gNB goes on after the phone is known to have moved, if no end marker comes from
/// the UPF. The new one takes what is late for as long after it stopped waiting. Our choice.
const LONGEST_FORWARDING: Duration = Duration::from_secs(5);
/// How long the new gNB waits for the end marker once the UPF sends the packets here. Our choice: it
/// takes the way from the UPF to the two gNBs once.
const LONGEST_WAIT: Duration = Duration::from_secs(1);
/// The same after a handover through the AMF, from the arrival of the phone to the first packet of
/// the UPF. Our choice: it leaves time for the AMF and the SMF, which tell the UPF.
const LONGEST_WAIT_ON_N2: Duration = Duration::from_secs(3);
/// The same after a handover through the AMF, while nothing has come from the old gNB. That one may
/// have been told to forward nothing, for example because the UPF was too slow to make a tunnel, and
/// nobody says so here. Our choice: longer than two more ways over N3 take.
const LONGEST_WAIT_FOR_FIRST: Duration = Duration::from_millis(100);
/// How many packets wait for one session on each of the two ways. Our choice. Before the phone is
/// here, more are dropped. Then, those of the UPF do not wait any longer for their turn.
const MAX_WAITING: usize = 1024;

/// The sessions whose packets go from one gNB to another.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Forwards {
    /// Those of phones that left, by the tunnel from the UPF.
    away: BTreeMap<Teid, Away>,
    /// Those of phones that came or are about to, by the tunnel from the UPF.
    here: BTreeMap<Teid, Here>,
    /// For each tunnel from another gNB, how its packets come and the tunnel from the UPF.
    from_gnbs: BTreeMap<Teid, (Link, Teid)>,
}

/// Where the packets of a session go.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Away {
    phone: NodeId,
    /// The new gNB, or the UPF.
    to: (Link, NodeId),
    /// The tunnel there.
    tunnel: Teid,
    flows: Vec<Qfi>,
    /// Once the phone is known to be there.
    timer: Option<TimerId>,
}

/// What waits for its turn.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Here {
    /// The tunnel from the other gNB.
    tunnel: Teid,
    /// What came from there before the phone did.
    from_gnb: VecDeque<Waiting>,
    /// What was too much of that.
    lost: Amount,
    /// What came from the UPF, which has to wait for the end marker of the other gNB.
    from_upf: VecDeque<Waiting>,
    /// Whether the end marker is to be expected.
    use_of_tunnel: Use,
    /// Whether both ways go straight to the phone, because too many packets waited or for too long.
    is_out_of_order: bool,
    /// Whether the end marker did not come in time.
    is_late: bool,
    /// Once the UPF sends the packets here.
    timer: Option<TimerId>,
}

/// What the new gNB knows about a tunnel from the old one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Use {
    /// Nothing came yet.
    Unknown,
    /// Nor since the UPF sends the packets here, so the timer is a short one.
    Doubtful,
    /// Something came, so the end marker comes too.
    Certain,
}

/// A datagram, and where it came from.
type Waiting = (Link, NodeId, TunnelDatagram);

/// What an old gNB does with the packets that still come for a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PassedOn {
    /// The phone that has left.
    pub phone: NodeId,
    /// The tunnel in which the packets come.
    pub tunnel: Teid,
    /// The new gNB, or a UPF that sends them there.
    pub to: NodeId,
    /// The tunnel there.
    pub next: Teid,
}

impl Forwards {
    /// The tunnel from another gNB for a session, by that from the UPF.
    pub(crate) fn tunnel_from_gnb(&self, downlink: Teid) -> Option<Teid> {
        self.here.get(&downlink).map(|here| here.tunnel)
    }

    pub(crate) fn away(&self) -> impl Iterator<Item = PassedOn> {
        self.away.iter().map(|(tunnel, away)| PassedOn {
            phone: away.phone,
            tunnel: *tunnel,
            to: away.to.1,
            next: away.tunnel,
        })
    }

    /// Whether another gNB sends packets in this tunnel.
    pub(crate) fn uses(&self, tunnel: Teid) -> bool {
        self.from_gnbs.contains_key(&tunnel) || self.away.contains_key(&tunnel)
    }

    /// For a tunnel from another gNB, how its packets come and the tunnel from the UPF of the same
    /// session.
    pub(crate) fn downlink_of(&self, tunnel: Teid) -> Option<(Link, Teid)> {
        self.from_gnbs.get(&tunnel).copied()
    }

    /// Whether packets from the UPF in this tunnel go to another gNB.
    pub(crate) fn is_away(&self, tunnel: Teid) -> bool {
        self.away.contains_key(&tunnel)
    }

    /// Whether packets from the UPF in this tunnel have to wait.
    pub(crate) fn has_to_wait(&self, tunnel: Teid) -> bool {
        (self.here.get(&tunnel)).is_some_and(|here| !here.is_out_of_order)
    }

    /// The new gNB or the UPF does not know this tunnel. Returns whether this gNB used it.
    pub(crate) fn lose_tunnel(
        &mut self,
        there: (Link, NodeId),
        tunnel: Teid,
        ctx: &mut Ctx<'_>,
    ) -> bool {
        let is_lost = |away: &Away| (away.to, away.tunnel) == (there, tunnel);
        let lost: Vec<_> = (self.away.extract_if(.., |_, away| is_lost(away))).collect();
        for (_, away) in &lost {
            cancel(away.timer, ctx);
        }
        !lost.is_empty()
    }
}

fn cancel(timer: Option<TimerId>, ctx: &mut Ctx<'_>) {
    if let Some(timer) = timer {
        ctx.cancel_timer(timer);
    }
}

/// The user packets in a datagram.
pub(crate) fn amount_in(datagram: &TunnelDatagram) -> Amount {
    let octets = match Packet::decode(&datagram.octets).map(|packet| packet.message) {
        Ok(gtpu::Message::Data(octets)) => octets.len(),
        _ => return Amount::default(),
    };
    amount_of(datagram.stands_for, octets)
}

impl Gnb {
    /// Makes a tunnel for what the old gNB of a phone still gets, if it offers to forward that.
    /// The packets come over `link`, and `downlink` is the tunnel from the UPF.
    pub(crate) fn accept_forwarding(
        &mut self,
        offered: &[Qfi],
        flows: &[Qfi],
        (link, downlink): (Link, Teid),
    ) -> Option<Forwarding> {
        let flows = flows.iter().filter(|flow| offered.contains(flow));
        let flows: Vec<_> = flows.copied().collect();
        if flows.is_empty() {
            return None;
        }
        let tunnel = self.sessions.new_tunnel(&self.forwards);
        let here = Here {
            tunnel,
            from_gnb: VecDeque::new(),
            lost: Amount::default(),
            from_upf: VecDeque::new(),
            use_of_tunnel: Use::Unknown,
            is_out_of_order: false,
            is_late: false,
            timer: None,
        };
        self.forwards.here.insert(downlink, here);
        self.forwards.from_gnbs.insert(tunnel, (link, downlink));
        Some(Forwarding {
            flows,
            downlink: Some(Tunnel {
                address: TunnelAddress::V4(self.config.n3_address),
                teid: tunnel,
            }),
        })
    }

    /// Sends the packets for a phone after it, to the gNB that takes these sessions.
    ///
    /// The address of the tunnel does not matter, because the gNB knows the other one anyway.
    pub(crate) fn forward_to(
        &mut self,
        gnb: NodeId,
        phone: NodeId,
        id: RanUeNgapId,
        admitted: &[AdmittedSession],
    ) {
        for (session, data) in self.sessions.of(id) {
            let admitted = admitted.iter().find(|other| other.session == session);
            let wanted = admitted.and_then(|admitted| admitted.forwarding.as_ref());
            let Some(wanted) = wanted else {
                continue;
            };
            if let Some(Tunnel { teid, .. }) = wanted.downlink {
                let away = Away {
                    phone,
                    to: (Link::Xn, gnb),
                    tunnel: teid,
                    flows: wanted.flows.clone(),
                    timer: None,
                };
                self.forwards.away.insert(data.downlink, away);
            }
        }
    }

    /// Sends the packets for a phone after it, through the UPF, for the sessions of which the SMF
    /// says where they go.
    pub(crate) fn forward_through_upf(
        &mut self,
        phone: NodeId,
        id: RanUeNgapId,
        moving: &[SessionItem],
    ) {
        for (session, data) in self.sessions.of(id) {
            let item = moving.iter().find(|item| item.session == session);
            let command = item.and_then(|it| HandoverCommandTransfer::decode(&it.transfer.0).ok());
            let Some(HandoverCommandTransfer {
                forwarding: Some(Tunnel { address, teid }),
                flows,
                // It has none, because the old gNB, which is this one, named none.
                bearers: _,
            }) = command
            else {
                continue;
            };
            if let Some(upf) = self.upf_at(address) {
                let away = Away {
                    phone,
                    to: (Link::N3, upf),
                    tunnel: teid,
                    flows,
                    timer: None,
                };
                self.forwards.away.insert(data.downlink, away);
            }
        }
    }

    /// Keeps a datagram that came too early.
    pub(crate) fn keep(
        &mut self,
        (sender, downlink): (Sender, Teid),
        mut waiting: Waiting,
        ctx: &mut Ctx<'_>,
    ) {
        // Its packets go on together.
        let example = &mut waiting.2.stands_for;
        *example = example.map(Example::at_once);
        let is_coming = self.is_coming(downlink);
        let Some(here) = self.forwards.here.get_mut(&downlink) else {
            return;
        };
        let is_on_n2 = matches!(
            self.forwards.from_gnbs.get(&here.tunnel),
            Some((Link::N3, _))
        );
        if is_on_n2 && sender == Sender::Upf && here.from_upf.is_empty() && here.timer.is_some() {
            // Now it is known that the UPF sends here.
            cancel(here.timer, ctx);
            let longest = if here.use_of_tunnel == Use::Certain {
                LONGEST_WAIT
            } else {
                here.use_of_tunnel = Use::Doubtful;
                LONGEST_WAIT_FOR_FIRST
            };
            here.timer = Some(ctx.set_timer(longest, Timer::Forwarding(here.tunnel)));
        }
        let queue = match sender {
            Sender::Upf => &mut here.from_upf,
            Sender::OldGnb => &mut here.from_gnb,
        };
        if queue.len() < MAX_WAITING {
            queue.push_back(waiting);
        } else if is_coming {
            here.lost = here.lost.plus(amount_in(&waiting.2));
            self.lose_waiting(downlink, [waiting], ctx);
        } else {
            here.from_upf.push_back(waiting);
            self.wait_no_longer(downlink, ctx);
        }
    }

    /// Something came from the other gNB of a session, so it is worth to wait for the end marker.
    pub(crate) fn note_forwarded(&mut self, downlink: Teid, ctx: &mut Ctx<'_>) {
        let Some(here) = self.forwards.here.get_mut(&downlink) else {
            return;
        };
        let before = core::mem::replace(&mut here.use_of_tunnel, Use::Certain);
        if before == Use::Doubtful && !here.is_late {
            cancel(here.timer, ctx);
            here.timer = Some(ctx.set_timer(LONGEST_WAIT, Timer::Forwarding(here.tunnel)));
        }
    }

    /// The phone is about to go on to another gNB, so it gets what waits now, unless that can
    /// follow it.
    pub(crate) fn deliver_before_leaving(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) {
        for downlink in self.downlinks(id) {
            if !self.forwards.is_away(downlink) {
                self.wait_no_longer(downlink, ctx);
            }
        }
    }

    /// Notes that packets in this tunnel from the UPF did not get to their phone.
    fn lose_waiting(
        &mut self,
        downlink: Teid,
        lost: impl IntoIterator<Item = Waiting>,
        ctx: &mut Ctx<'_>,
    ) {
        let receiver = self.sessions.of_tunnel(downlink);
        let phone = receiver.and_then(|(id, _)| self.connections.of_ran_id(id)?.phone);
        for amount in lost.into_iter().map(|waiting| amount_in(&waiting.2)) {
            if amount != Amount::default() {
                self.lose_between_gnbs(phone, amount, ctx);
            }
        }
    }

    /// Notes that a packet was lost because its phone is on its way. It has no name here before it
    /// is there.
    pub(crate) fn lose_between_gnbs(
        &mut self,
        phone: Option<NodeId>,
        amount: Amount,
        ctx: &mut Ctx<'_>,
    ) {
        let lost = match phone {
            Some(phone) => self.lost_between_gnbs.entry(phone).or_default(),
            None => &mut self.lost_before_arrival,
        };
        *lost = lost.plus(amount);
        ctx.emit(|| Event::PacketDropped(DropReason::BetweenGnbs));
    }

    /// The phone is here, and gets what the other gNB has sent already.
    pub(crate) fn deliver_forwarded(&mut self, phone: NodeId, id: RanUeNgapId, ctx: &mut Ctx<'_>) {
        for downlink in self.downlinks(id) {
            let Some(here) = self.forwards.here.get_mut(&downlink) else {
                continue;
            };
            let waiting = core::mem::take(&mut here.from_gnb);
            let lost = core::mem::take(&mut here.lost);
            if lost != Amount::default() {
                // Now it is known whose packets these were.
                let of_phone = self.lost_between_gnbs.entry(phone).or_default();
                *of_phone = of_phone.plus(lost);
                let unknown = &mut self.lost_before_arrival;
                unknown.packets = unknown.packets.saturating_sub(lost.packets);
                unknown.octets = unknown.octets.saturating_sub(lost.octets);
            }
            for (link, from, datagram) in waiting {
                self.receive_in_tunnel(link, from, datagram, ctx);
            }
        }
    }

    /// The UPF sends the packets here now or soon, so the end marker has to come soon.
    pub(crate) fn expect_end(&mut self, id: RanUeNgapId, path: HandoverPath, ctx: &mut Ctx<'_>) {
        let longest = match path {
            HandoverPath::Xn => LONGEST_WAIT,
            HandoverPath::N2 => LONGEST_WAIT_ON_N2,
        };
        for downlink in self.downlinks(id) {
            if let Some(here) = self.forwards.here.get_mut(&downlink) {
                let timer = Timer::Forwarding(here.tunnel);
                here.timer = Some(ctx.set_timer(longest, timer));
            }
        }
    }

    /// Gives the phone what came from the UPF. A packet in the wrong order is better than none, and
    /// more can still come from the other gNB.
    fn wait_no_longer(&mut self, downlink: Teid, ctx: &mut Ctx<'_>) {
        let Some(here) = self.forwards.here.get_mut(&downlink) else {
            return;
        };
        here.is_out_of_order = true;
        for (link, from, datagram) in core::mem::take(&mut here.from_upf) {
            self.receive_in_tunnel(link, from, datagram, ctx);
        }
    }

    /// Nothing more comes from the other gNB, so it is the turn of what came from the UPF.
    pub(crate) fn let_through(&mut self, downlink: Teid, ctx: &mut Ctx<'_>) {
        let Some(here) = self.forwards.here.remove(&downlink) else {
            return;
        };
        self.forwards.from_gnbs.remove(&here.tunnel);
        cancel(here.timer, ctx);
        for (link, from, datagram) in here.from_upf {
            self.receive_in_tunnel(link, from, datagram, ctx);
        }
    }

    /// Sends a packet or an end marker for a session to the other gNB. If that one does not want it,
    /// returns the phone.
    pub(crate) fn forward(
        &self,
        downlink: Teid,
        packet: &Packet<'_>,
        datagram: &TunnelDatagram,
        ctx: &mut Ctx<'_>,
    ) -> Option<NodeId> {
        let away = self.forwards.away.get(&downlink)?;
        let is_wanted = match packet.container {
            Some(PduSessionContainer::Downlink(about)) => away.flows.contains(&about.qfi),
            _ => packet.message == gtpu::Message::EndMarker,
        };
        let there = Packet {
            teid: away.tunnel,
            ..*packet
        };
        // It is as long as before.
        let Some(octets) = there.encode().ok().filter(|_| is_wanted) else {
            return Some(away.phone);
        };
        let datagram = TunnelDatagram {
            octets,
            marking: datagram.marking,
            stands_for: datagram.stands_for,
        };
        let (link, to) = away.to;
        ctx.send(to, link.message(datagram));
        None
    }

    /// Nothing more comes from the UPF for the other gNB.
    pub(crate) fn stop_forwarding(&mut self, downlink: Teid, ctx: &mut Ctx<'_>) {
        if let Some(away) = self.forwards.away.remove(&downlink) {
            cancel(away.timer, ctx);
        }
    }

    /// No end marker came in this tunnel, so the gNB goes on without.
    pub(crate) fn forwarding_expired(&mut self, tunnel: Teid, ctx: &mut Ctx<'_>) {
        let Some((_, downlink)) = self.forwards.downlink_of(tunnel) else {
            ctx.emit(|| Event::TunnelNotEnded(tunnel));
            self.forwards.away.remove(&tunnel);
            return;
        };
        let here = self.forwards.here.get_mut(&downlink);
        let Some(here) = here.filter(|here| !here.is_late) else {
            return self.let_through(downlink, ctx);
        };
        here.is_late = true;
        here.timer = Some(ctx.set_timer(LONGEST_FORWARDING, Timer::Forwarding(tunnel)));
        ctx.emit(|| Event::TunnelNotEnded(tunnel));
        self.wait_no_longer(downlink, ctx);
    }

    /// Removes a session of a phone. Returns whether it had it.
    pub(crate) fn remove_session(
        &mut self,
        id: RanUeNgapId,
        session: PduSessionId,
        ctx: &mut Ctx<'_>,
    ) -> bool {
        if let Some(downlink) = self.sessions.get(id, session).map(|data| data.downlink) {
            self.end_forwarding(downlink, false, ctx);
            self.seconds.note_end(id, session);
        }
        self.sessions.remove(id, session)
    }

    /// Removes all sessions of a phone, and returns which it had. If it is at another gNB now,
    /// packets still go there for a while.
    pub(crate) fn remove_sessions(
        &mut self,
        id: RanUeNgapId,
        has_moved: bool,
        ctx: &mut Ctx<'_>,
    ) -> Vec<PduSessionId> {
        for downlink in self.downlinks(id) {
            self.end_forwarding(downlink, has_moved, ctx);
        }
        self.sessions.remove_all(id)
    }

    fn end_forwarding(&mut self, downlink: Teid, has_moved: bool, ctx: &mut Ctx<'_>) {
        if has_moved && self.forwards.is_away(downlink) {
            // It came and went on at once.
            self.let_through(downlink, ctx);
            if let Some(away) = self.forwards.away.get_mut(&downlink) {
                let timer = Timer::Forwarding(downlink);
                away.timer = Some(ctx.set_timer(LONGEST_FORWARDING, timer));
            }
            return;
        }
        self.stop_forwarding(downlink, ctx);
        if let Some(here) = self.forwards.here.remove(&downlink) {
            self.forwards.from_gnbs.remove(&here.tunnel);
            cancel(here.timer, ctx);
            let waiting = here.from_gnb.into_iter().chain(here.from_upf);
            self.lose_waiting(downlink, waiting, ctx);
        }
    }

    /// The tunnels from the UPF of the sessions of a phone.
    fn downlinks(&self, id: RanUeNgapId) -> Vec<Teid> {
        self.sessions
            .of(id)
            .map(|(_, data)| data.downlink)
            .collect()
    }
}
