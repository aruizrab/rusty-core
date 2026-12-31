//! Passes the packets on that still reach the old gNB of a phone, to the new one (TS 38.300
//! §9.2.3.2.3). They go over Xn if the two arranged the handover there, or else through the UPF
//! (TS 23.502 §4.9.1.3.3, step 3b).
//!
//! The new gNB says where it wants them, with one tunnel for each session. It gives the phone what
//! comes there first, and only then what comes from the UPF, so that all packets stay in order.
//! An end marker says that no more come from the old gNB.
//!
//! It is the same between the two gNBs of a phone that uses both, when a session goes from one to the
//! other (see [`paths`](crate::paths)). The old gNB of a session is then the one that had it before.

use alloc::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    vec::Vec,
};
use core::time::Duration;

use rusty_core_codec::{
    gtpu::{self, Packet, PduSessionContainer},
    ngap::{HandoverCommandTransfer, RanUeNgapId, SessionItem, Tunnel},
    traffic::{Amount, Example, TunnelDatagram, amount_of},
    xnap::Forwarding,
};
use rusty_core_node::{NodeId, Time, TimerId};
use rusty_core_types::{PduSessionId, Qfi, Teid};
use serde::{Deserialize, Serialize};

use crate::{
    Ctx, DataSession, DropReason, Event, Gnb, HandoverPath, Timer,
    user_plane::{Link, Sender},
};

/// How long the old gNB goes on after the phone is known to have moved, if no end marker comes from
/// the UPF. The new one takes what is late for as long after it stopped waiting. Our choice.
const LONGEST_FORWARDING: Duration = Duration::from_secs(5);
/// How long the packets in the old tunnel of a session that came back still go to the former second gNB, so that
/// they stay behind those before them. Our choice: that gNB forgets the phone later.
const OLD_WAY: Duration = Duration::from_secs(10);
/// How long a former second gNB can send packets for such a session if it is not the last one. Our choice: as long
/// as it passes them on (see `guests.rs`).
const LONGEST_WAY_BACK: Duration = Duration::from_secs(40);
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
    /// The tunnels in which the UPF does not send any more, although nobody else has the session yet.
    #[serde(default)]
    ended: BTreeSet<Teid>,
    /// What came from the UPF for phones that are not here any more, until another gNB says where it wants
    /// that.
    #[serde(default)]
    left_behind: BTreeMap<Teid, VecDeque<Waiting>>,
    /// The tunnels of sessions that got another one, in which the UPF may still send.
    #[serde(default)]
    replaced: BTreeMap<Teid, Replaced>,
}

/// What came instead of a tunnel from the UPF.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct Replaced {
    /// The tunnel that the session has now.
    by: Teid,
    /// Once it is known that the UPF does not send in the old one any more: how long packets may be under way.
    until: Option<Time>,
}

/// Where the packets of a session go.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Away {
    /// If it is known here.
    phone: Option<NodeId>,
    /// The new gNB, or the UPF.
    to: (Link, NodeId),
    /// The tunnel there.
    tunnel: Teid,
    flows: Vec<Qfi>,
    /// The other flows of the session, whose packets it does not want. `None` if they are not known.
    #[serde(default)]
    unwanted: Option<Vec<Qfi>>,
    /// Whether the UPF sends nothing here, so that the end marker of the gNB before this one is the
    /// last thing to pass on.
    #[serde(default)]
    ends_with_old: bool,
    /// The tunnel for the UPF there, if that is the second gNB of the phone.
    #[serde(default)]
    from_upf_there: Option<Teid>,
    /// Whether the UPF never hears of that one. The end marker of this gNB is the last thing in both then.
    #[serde(default)]
    is_unused_there: bool,
    /// Once the phone is known to be there.
    timer: Option<TimerId>,
}

impl Away {
    /// The flow in which a packet goes on. Our choice, as for a phone that is here: packets of a flow that ended just
    /// before go on in another one.
    fn flow_for(&self, flow: Qfi) -> Option<Qfi> {
        if self.flows.contains(&flow) {
            return Some(flow);
        }
        let has_ended = (self.unwanted.as_ref()).is_some_and(|unwanted| !unwanted.contains(&flow));
        self.flows.first().copied().filter(|_| has_ended)
    }
}

/// The flows of a session that are not among these.
fn others(data: &DataSession, flows: &[Qfi]) -> Vec<Qfi> {
    let all = data.flows.iter().map(|flow| flow.id);
    all.filter(|flow| !flows.contains(flow)).collect()
}

/// Where another gNB wants the packets of a session.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Onward {
    tunnel: Teid,
    flows: Vec<Qfi>,
}

impl Onward {
    /// `None` if it wants none. The address of the tunnel does not matter, because the gNB knows the
    /// other one anyway.
    pub(crate) fn to(wanted: &Forwarding) -> Option<Self> {
        Some(Self {
            tunnel: wanted.downlink?.teid,
            flows: wanted.flows.clone(),
        })
    }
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

/// What a gNB does with packets for a session that another gNB has now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PassedOn {
    /// The phone, if this gNB knows it.
    pub phone: Option<NodeId>,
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

    /// The UPF should send the packets of a session in another tunnel, but may go on with this one.
    pub(crate) fn replace(&mut self, before: Teid, by: Teid, now: Time) {
        self.replaced
            .retain(|_, it| it.until.is_none_or(|until| now < until));
        for other in self.replaced.values_mut().filter(|it| it.by == before) {
            other.by = by;
        }
        self.replaced.insert(before, Replaced { by, until: None });
        // It can be an old one again.
        self.replaced.remove(&by);
    }

    /// Whether any tunnel may be in use that a session does not have any more.
    pub(crate) fn has_replaced(&self) -> bool {
        !self.replaced.is_empty()
    }

    /// The tunnel that took the place of this one, if packets can still come here.
    pub(crate) fn replaced_by(&self, tunnel: Teid, now: Time) -> Option<Teid> {
        let replaced = self.replaced.get(&tunnel)?;
        let is_over = replaced.until.is_some_and(|until| until <= now);
        (!is_over).then_some(replaced.by)
    }

    /// The UPF does not send in the tunnels any more that this one has replaced. What it has sent before can still
    /// come.
    pub(crate) fn settle(&mut self, downlink: Teid, now: Time) {
        for replaced in self.replaced.values_mut() {
            if replaced.by == downlink && replaced.until.is_none() {
                replaced.until = Some(now.after(LONGEST_FORWARDING));
            }
        }
    }

    /// For a tunnel from another gNB, how its packets come and the tunnel from the UPF of the same
    /// session.
    pub(crate) fn downlink_of(&self, tunnel: Teid) -> Option<(Link, Teid)> {
        self.from_gnbs.get(&tunnel).copied()
    }

    /// The tunnel of which the packets go to the second gNB that has this tunnel for the UPF. Looks at all.
    pub(crate) fn way_to(&self, gnb: NodeId, from_upf_there: Teid) -> Option<Teid> {
        let goes_there =
            |away: &Away| away.to == (Link::Xn, gnb) && away.from_upf_there == Some(from_upf_there);
        let mut all = self.away.iter();
        all.find(|(_, away)| goes_there(away)).map(|(it, _)| *it)
    }

    /// Whether packets from the UPF in this tunnel go to another gNB.
    pub(crate) fn is_away(&self, tunnel: Teid) -> bool {
        self.away.contains_key(&tunnel)
    }

    /// The UPF says that it sends nothing more in this tunnel, or it sends something after all.
    pub(crate) fn note_end(&mut self, tunnel: Teid, has_ended: bool) {
        if has_ended {
            self.ended.insert(tunnel);
        } else {
            self.ended.remove(&tunnel);
        }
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
            downlink: Some(self.tunnel_to(tunnel)),
        })
    }

    /// The tunnel that the gNB has made for the packets of these flows, if it still expects some.
    pub(crate) fn accepted_forwarding(
        &self,
        downlink: Teid,
        offered: Vec<Qfi>,
    ) -> Option<Forwarding> {
        let here = self.forwards.here.get(&downlink)?;
        (!offered.is_empty()).then(|| Forwarding {
            flows: offered,
            downlink: Some(self.tunnel_to(here.tunnel)),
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
        wanted: &[(PduSessionId, Option<&Forwarding>)],
    ) {
        for (session, data) in self.sessions.of(id) {
            let wanted = wanted.iter().find(|(other, _)| *other == session);
            let Some(wanted) = wanted.and_then(|(_, wanted)| *wanted) else {
                continue;
            };
            if let Some(Tunnel { teid, .. }) = wanted.downlink {
                let away = Away {
                    phone: Some(phone),
                    to: (Link::Xn, gnb),
                    tunnel: teid,
                    flows: wanted.flows.clone(),
                    unwanted: Some(others(data, &wanted.flows)),
                    ends_with_old: self.is_unused(id, session),
                    from_upf_there: None,
                    is_unused_there: false,
                    timer: None,
                };
                self.forwards.away.insert(data.downlink, away);
            }
        }
    }

    /// The same for the packets in one tunnel from the UPF. The other gNB of the phone wants them
    /// there.
    pub(crate) fn send_away(
        &mut self,
        (downlink, phone): (Teid, Option<NodeId>),
        to: (Link, NodeId),
        Onward { tunnel, flows }: Onward,
        (from_upf_there, ends_with_old): (Option<Teid>, bool),
        ctx: &mut Ctx<'_>,
    ) {
        self.stop_forwarding(downlink, ctx);
        let data = self.sessions.of_tunnel(downlink);
        let data = data.and_then(|(phone, session)| self.sessions.get(phone, session));
        let unwanted = data.map(|data| others(data, &flows));
        let away = Away {
            phone,
            to,
            tunnel,
            flows,
            unwanted,
            ends_with_old,
            from_upf_there,
            is_unused_there: false,
            timer: None,
        };
        self.forwards.away.insert(downlink, away);
        let left_behind = self.forwards.left_behind.remove(&downlink);
        for waiting in left_behind.unwrap_or_default() {
            // The tunnel in which it came may be gone by now.
            let (_, _, datagram) = &waiting;
            let packet = Packet::decode(&datagram.octets);
            if !packet.is_ok_and(|packet| self.forward(downlink, &packet, datagram, ctx)) {
                self.lose_between_gnbs(phone, amount_in(&waiting.2), ctx);
            }
        }
        if self.forwards.ended.contains(&downlink) {
            // The end marker came before the news from the other gNB.
            let end = Packet {
                teid: downlink,
                sequence: None,
                container: None,
                message: gtpu::Message::EndMarker,
            };
            self.forward(downlink, &end, &TunnelDatagram::new(Vec::new()), ctx);
            self.stop_forwarding(downlink, ctx);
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
                    phone: Some(phone),
                    to: (Link::N3, upf),
                    tunnel: teid,
                    unwanted: Some(others(data, &flows)),
                    flows,
                    ends_with_old: self.is_unused(id, session),
                    from_upf_there: None,
                    is_unused_there: false,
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
        if !is_on_n2 && sender == Sender::Upf && here.timer.is_none() {
            here.timer = Some(ctx.set_timer(LONGEST_WAIT, Timer::Forwarding(here.tunnel)));
        }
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

    /// Keeps a datagram for a guest that is not here any more, because its other gNB is about to say where it
    /// wants that.
    pub(crate) fn keep_for_other(&mut self, downlink: Teid, waiting: Waiting, ctx: &mut Ctx<'_>) {
        let queue = self.forwards.left_behind.entry(downlink).or_default();
        if queue.len() < MAX_WAITING {
            queue.push_back(waiting);
        } else {
            self.lose_waiting(downlink, [waiting], ctx);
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
            self.stop_keeping(downlink, Some(phone), ctx);
        }
    }

    /// The same for one session. Its packets go on to another gNB if that wants them. Without a
    /// phone, they are lost otherwise.
    pub(crate) fn stop_keeping(
        &mut self,
        downlink: Teid,
        phone: Option<NodeId>,
        ctx: &mut Ctx<'_>,
    ) {
        let Some(here) = self.forwards.here.get_mut(&downlink) else {
            return;
        };
        let waiting = core::mem::take(&mut here.from_gnb);
        let lost = core::mem::take(&mut here.lost);
        if let Some(phone) = phone.filter(|_| lost != Amount::default()) {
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

    /// The UPF sends the packets here now or soon, so the end marker has to come soon.
    pub(crate) fn expect_end(&mut self, id: RanUeNgapId, path: HandoverPath, ctx: &mut Ctx<'_>) {
        let longest = match path {
            HandoverPath::Xn => LONGEST_WAIT,
            HandoverPath::N2 => LONGEST_WAIT_ON_N2,
        };
        for downlink in self.downlinks(id) {
            self.expect_end_for(downlink, longest, ctx);
        }
    }

    /// The same for one session that goes from one gNB of a phone to the other.
    pub(crate) fn expect_end_of(&mut self, downlink: Teid, ctx: &mut Ctx<'_>) {
        self.expect_end_for(downlink, LONGEST_WAIT, ctx);
    }

    fn expect_end_for(&mut self, downlink: Teid, longest: Duration, ctx: &mut Ctx<'_>) {
        if let Some(here) = self.forwards.here.get_mut(&downlink) {
            let timer = Timer::Forwarding(here.tunnel);
            cancel(here.timer.take(), ctx);
            here.timer = Some(ctx.set_timer(longest, timer));
        }
    }

    /// Another tunnel takes the place of this one, in which packets may still come from the UPF or
    /// from another gNB.
    pub(crate) fn end_later(&mut self, downlink: Teid, time: Duration, ctx: &mut Ctx<'_>) {
        if let Some(away) = self.forwards.away.get_mut(&downlink) {
            let timer = ctx.set_timer(time, Timer::Forwarding(downlink));
            cancel(away.timer.replace(timer), ctx);
        }
        if let Some(here) = self.forwards.here.get_mut(&downlink)
            && here.timer.is_none()
        {
            here.timer = Some(ctx.set_timer(time, Timer::Forwarding(here.tunnel)));
        }
    }

    /// The same for a session that comes back from the second gNB. That one gets what comes in the old tunnel for a
    /// short time, but a gNB before it may go on to send here until the core has answered.
    pub(crate) fn end_way_there(&mut self, downlink: Teid, ctx: &mut Ctx<'_>) {
        if let Some(here) = self.forwards.here.get_mut(&downlink)
            && here.timer.is_none()
        {
            let timer = Timer::Forwarding(here.tunnel);
            here.timer = Some(ctx.set_timer(LONGEST_WAY_BACK, timer));
        }
        self.end_later(downlink, OLD_WAY, ctx);
    }

    /// The UPF does not send in this tunnel any more, so its end marker has to come soon.
    pub(crate) fn end_soon(&mut self, downlink: Teid, ctx: &mut Ctx<'_>) {
        self.end_later(downlink, LONGEST_FORWARDING, ctx);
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

    /// The other gNB of a session says that nothing more comes from there. If that was all, whoever
    /// gets the packets next hears the same.
    pub(crate) fn old_gnb_ends(
        &mut self,
        downlink: Teid,
        packet: &Packet<'_>,
        datagram: &TunnelDatagram,
        ctx: &mut Ctx<'_>,
    ) {
        self.let_through(downlink, ctx);
        let away = self.forwards.away.get(&downlink);
        if away.is_some_and(|away| away.ends_with_old) {
            self.forward(downlink, packet, datagram, ctx);
            self.stop_forwarding(downlink, ctx);
        }
    }

    /// Sends a packet or an end marker for a session to the other gNB. Returns whether that one wants
    /// it.
    pub(crate) fn forward(
        &self,
        downlink: Teid,
        packet: &Packet<'_>,
        datagram: &TunnelDatagram,
        ctx: &mut Ctx<'_>,
    ) -> bool {
        let Some(away) = self.forwards.away.get(&downlink) else {
            return false;
        };
        let mut container = packet.container;
        let is_wanted = if let Some(PduSessionContainer::Downlink(about)) = &mut container {
            let flow = away.flow_for(about.qfi);
            about.qfi = flow.unwrap_or(about.qfi);
            flow.is_some()
        } else {
            packet.message == gtpu::Message::EndMarker
        };
        let there = Packet {
            teid: away.tunnel,
            container,
            ..*packet
        };
        // It is as long as before.
        let Some(octets) = there.encode().ok().filter(|_| is_wanted) else {
            return false;
        };
        let datagram = TunnelDatagram {
            octets,
            marking: datagram.marking,
            stands_for: datagram.stands_for,
        };
        let (link, to) = away.to;
        ctx.send(to, link.message(datagram));
        if let Some(there) = away.from_upf_there.filter(|_| away.is_unused_there)
            && packet.message == gtpu::Message::EndMarker
        {
            send_end(to, there, ctx);
        }
        true
    }

    /// The UPF never hears of this tunnel of the other gNB, so nothing comes there after the packets that this
    /// gNB passes on. The other one has to know that, because it can have to pass them on as well.
    pub(crate) fn end_unused(
        &mut self,
        downlink: Option<Teid>,
        (gnb, there): (NodeId, Teid),
        ctx: &mut Ctx<'_>,
    ) {
        let away = downlink.and_then(|downlink| self.forwards.away.get_mut(&downlink));
        if let Some(away) = away {
            away.is_unused_there = true;
        } else {
            send_end(gnb, there, ctx);
        }
    }

    /// The core refused to have the UPF send in this tunnel. If its packets go to another gNB, those that come from
    /// the gNB before this one are all.
    pub(crate) fn ends_with_old(&mut self, downlink: Teid) {
        if let Some(away) = self.forwards.away.get_mut(&downlink) {
            away.ends_with_old = true;
        }
    }

    /// Whose packets in this tunnel go to another gNB.
    pub(crate) fn sent_away(&self, downlink: Teid) -> Option<NodeId> {
        self.forwards.away.get(&downlink)?.phone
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

    /// Removes a session of a phone. Returns whether it had it. If another gNB has it now, packets
    /// still go there for a while.
    pub(crate) fn remove_session(
        &mut self,
        id: RanUeNgapId,
        session: PduSessionId,
        has_moved: bool,
        ctx: &mut Ctx<'_>,
    ) -> bool {
        if let Some(downlink) = self.sessions.get(id, session).map(|data| data.downlink) {
            self.end_forwarding(downlink, has_moved, ctx);
            self.seconds.note_end(id, session);
        }
        self.forget_path(id, session, ctx);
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
        self.forget_paths(id, has_moved, ctx);
        self.sessions.remove_all(id)
    }

    fn end_forwarding(&mut self, downlink: Teid, has_moved: bool, ctx: &mut Ctx<'_>) {
        self.forwards.note_end(downlink, false);
        if has_moved && self.forwards.is_away(downlink) {
            // Something may still come from the gNB before, too, and goes first.
            self.end_soon(downlink, ctx);
            return;
        }
        self.forwards.replaced.retain(|_, it| it.by != downlink);
        self.stop_forwarding(downlink, ctx);
        if let Some(waiting) = self.forwards.left_behind.remove(&downlink) {
            self.lose_waiting(downlink, waiting, ctx);
        }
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

/// Tells another gNB that nothing more comes in this tunnel (TS 29.281 §7.3.2).
fn send_end(gnb: NodeId, teid: Teid, ctx: &mut Ctx<'_>) {
    let end = Packet {
        teid,
        sequence: None,
        container: None,
        message: gtpu::Message::EndMarker,
    };
    if let Ok(octets) = end.encode() {
        ctx.send(gnb, Link::Xn.message(TunnelDatagram::new(octets)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: u64) -> Time {
        Time::ZERO.after(Duration::from_secs(seconds))
    }

    #[test]
    fn the_newest_tunnel_takes_the_place_of_all_before_it() {
        let mut forwards = Forwards::default();
        let [first, second, third, other, new] = [1, 2, 3, 4, 5].map(Teid);
        forwards.replace(first, second, at(0));
        forwards.replace(second, third, at(0));
        forwards.replace(other, new, at(0));
        let newest = |forwards: &Forwards, seconds| {
            [first, second, other].map(|it| forwards.replaced_by(it, at(seconds)))
        };
        assert_eq!(newest(&forwards, 99), [Some(third), Some(third), Some(new)]);
        // Those of another session stay, and a second time changes nothing.
        forwards.settle(third, at(100));
        forwards.settle(third, at(103));
        assert_eq!(
            newest(&forwards, 104),
            [Some(third), Some(third), Some(new)]
        );
        assert_eq!(newest(&forwards, 105), [None, None, Some(new)]);
        // What is over goes with the next one.
        assert_eq!(forwards.replaced.len(), 3);
        forwards.replace(new, Teid(6), at(105));
        assert_eq!(forwards.replaced.len(), 2);
        assert_eq!(forwards.replaced_by(other, at(105)), Some(Teid(6)));
    }

    /// The core refused to send the packets in the new one.
    #[test]
    fn a_tunnel_can_come_back() {
        let mut forwards = Forwards::default();
        let [first, second] = [1, 2].map(Teid);
        forwards.replace(first, second, at(0));
        forwards.replace(second, first, at(1));
        assert_eq!(forwards.replaced_by(first, at(1)), None);
        assert_eq!(forwards.replaced_by(second, at(1)), Some(first));
    }
}
