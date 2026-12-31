//! Carries the packets of phones in tunnels to the UPF (TS 23.501 §5.7.1.5, TS 29.281).

use alloc::vec::Vec;
use core::net::IpAddr;

use rusty_core_codec::{
    gtpu::{self, Packet, PduSessionContainer},
    ngap::{
        Cause, CauseRadioNetwork, NasNonDeliveryIndication, NasPdu, RanUeNgapId, TunnelAddress,
    },
    rate::Way,
    traffic::{IpPacket, TunnelDatagram},
};
use rusty_core_node::{NodeId, Time};
use rusty_core_types::{PduSessionId, Qfi, Teid};
use serde::{Deserialize, Serialize};

use crate::{
    Ctx, DataSession, Downlink, DropReason, Event, Gnb, Message, connections::Connection,
    sessions::NO_WAY,
};

impl DataSession {
    fn has_flow(&self, flow: Qfi) -> bool {
        self.flows.iter().any(|it| it.id == flow)
    }

    /// Takes a flow away. Packets that still come in it go on in another one.
    pub(crate) fn end_flow(&mut self, flow: Qfi) {
        self.flows.retain(|it| it.id != flow);
        if let Some(more) = &mut self.more {
            more.used.remove(&flow);
        }
    }

    /// The flow in which a packet goes on. Our choice: packets of a flow that the session does not have go in one
    /// without a guaranteed rate. The phone or the UPF may not know yet that a flow is gone. And if the phone came
    /// from another gNB or connected again in the middle of a change, it can know a flow of which this gNB hears
    /// later.
    fn flow_for(&self, flow: Qfi) -> Qfi {
        let mut others = self.flows.iter().filter(|it| it.rates.is_none());
        let other = others.next().filter(|_| !self.has_flow(flow));
        other.map_or(flow, |other| other.id)
    }
}

impl Gnb {
    /// A phone sent a packet in a flow of a session.
    pub(crate) fn receive_from_phone(
        &mut self,
        phone: NodeId,
        session: PduSessionId,
        flow: Qfi,
        packet: &IpPacket,
        ctx: &mut Ctx<'_>,
    ) {
        let connection = self.connections.of_phone(phone);
        let is_own = connection.is_some();
        let guest = || self.guests.id_of(phone);
        let Some(id) = connection.map(|it| it.ran_id).or_else(guest) else {
            // It missed that its connection ended.
            ctx.send(phone, Message::Downlink(Downlink::NoConnection));
            ctx.emit(|| Event::PacketDropped(DropReason::UnknownSession));
            return;
        };
        let data = self.sessions.get(id, session);
        let flow = data.map_or(flow, |data| data.flow_for(flow));
        match self.put_in_tunnel(id, session, flow, packet) {
            Ok((upf, mut datagram)) => {
                let place = (id, session, flow);
                let passes = self.keep_to_rate(place, Way::Uplink, packet.traffic(), ctx);
                if let Some(amount) = passes {
                    datagram.stands_for = datagram.stands_for.map(|all| all.first(amount));
                    ctx.send(upf, Message::N3(datagram));
                }
                self.use_connection(id, ctx);
            }
            Err(reason) => {
                // It missed that the radio of its session ended. A second gNB does not have all of them.
                if reason == DropReason::UnknownSession && is_own {
                    let released = Downlink::SessionReleased { session };
                    ctx.send(phone, Message::Downlink(released));
                }
                ctx.emit(|| Event::PacketDropped(reason));
            }
        }
    }

    /// The datagram with a packet of a phone, and the UPF that gets it.
    fn put_in_tunnel(
        &self,
        id: RanUeNgapId,
        session: PduSessionId,
        flow: Qfi,
        packet: &IpPacket,
    ) -> Result<(NodeId, TunnelDatagram), DropReason> {
        let session = self.sessions.get(id, session);
        let session = session.ok_or(DropReason::UnknownSession)?;
        if !session.has_flow(flow) {
            return Err(DropReason::UnknownFlow);
        }
        let upf = self.upf_at(session.uplink.address);
        let in_tunnel = Packet {
            teid: session.uplink.teid,
            sequence: None,
            container: Some(PduSessionContainer::Uplink(gtpu::Uplink::new(flow))),
            message: gtpu::Message::Data(&packet.octets),
        };
        let datagram = TunnelDatagram {
            octets: in_tunnel.encode().map_err(|_| DropReason::TooLong)?,
            marking: None,
            stands_for: packet.stands_for,
            departure: packet.departure.clone(),
        };
        Ok((upf.ok_or(DropReason::NoRoute)?, datagram))
    }

    /// The UPF at this end of a tunnel.
    pub(crate) fn upf_at(&self, address: TunnelAddress) -> Option<NodeId> {
        match address {
            TunnelAddress::V4(address) | TunnelAddress::Both(address, _) => {
                self.config.upfs.get(&address).copied()
            }
            TunnelAddress::V6(_) => None,
        }
    }

    /// A UPF or another gNB sent something in a tunnel, or about one.
    pub(crate) fn receive_in_tunnel(
        &mut self,
        link: Link,
        from: NodeId,
        datagram: TunnelDatagram,
        ctx: &mut Ctx<'_>,
    ) {
        let packet = match Packet::decode(&datagram.octets) {
            Ok(packet) => packet,
            Err(error) => {
                ctx.emit(|| Event::UnreadableTunnelPacket(error));
                if let Some(answer) = error.answer(0) {
                    send_about_tunnels((link, from), &answer, ctx);
                }
                return;
            }
        };
        match packet.message {
            gtpu::Message::Data(_) | gtpu::Message::EndMarker => {
                let is_end = packet.message == gtpu::Message::EndMarker;
                let mut known = self.downlink(link, packet.teid);
                if is_end && known.is_none() {
                    // The first gNB speaks for the UPF (see `paths.rs`).
                    known = self.downlink(Link::N3, packet.teid);
                }
                if self.forwards.has_replaced() && !is_end {
                    known = self.newest(link, packet.teid, known, ctx.now());
                }
                let Some((sender, downlink)) = known else {
                    self.refuse_packet((link, from), &packet, ctx);
                    return;
                };
                match sender {
                    Sender::OldGnb => self.note_forwarded(downlink, ctx),
                    Sender::Upf => self.forwards.note_end(downlink, false),
                }
                let is_early = match sender {
                    Sender::Upf => self.forwards.has_to_wait(downlink),
                    Sender::OldGnb => self.is_coming(downlink),
                };
                if is_early {
                    self.keep((sender, downlink), (link, from, datagram), ctx);
                } else if is_end {
                    self.end_tunnel(sender, downlink, (&packet, &datagram), ctx);
                } else if self.has_gone(downlink) && !self.forwards.is_away(downlink) {
                    self.keep_for_other(downlink, (link, from, datagram), ctx);
                } else {
                    self.receive_for_phone(downlink, &packet, &datagram, ctx);
                }
            }
            gtpu::Message::EchoRequest => {
                let answer = Packet {
                    teid: Teid(0),
                    // Always there, unless the sender makes a mistake (TS 29.281 §5.1).
                    sequence: Some(packet.sequence.unwrap_or(0)),
                    container: None,
                    message: gtpu::Message::EchoResponse,
                };
                send_about_tunnels((link, from), &answer, ctx);
            }
            gtpu::Message::ErrorIndication { teid, address } => {
                let was_forwarding = self.forwards.lose_tunnel((link, from), teid, ctx);
                if was_forwarding || link == Link::N3 {
                    ctx.emit(|| Event::TunnelLost(teid));
                }
                self.lose_uplink(from, (address, teid), ctx);
            }
            gtpu::Message::EchoResponse | gtpu::Message::SupportedExtensionHeaders(_) => {
                ctx.emit(|| Event::Unexpected { from });
            }
        }
    }

    /// A UPF does not know the tunnel of a session, for example because it restarted. The gNB lets the
    /// session go and tells the core (TS 23.527 §5.3.3.1).
    fn lose_uplink(&mut self, upf: NodeId, (address, teid): (IpAddr, Teid), ctx: &mut Ctx<'_>) {
        let IpAddr::V4(address) = address else {
            return;
        };
        let is_from_there = self.config.upfs.get(&address) == Some(&upf);
        let found = self.sessions.of_uplink(address, teid);
        let Some((id, session)) = found.filter(|_| is_from_there) else {
            return;
        };
        // The new gNB of a phone that is about to change finds out by itself.
        if self.handovers.has_left(id) {
            return;
        }
        if let Some(connection) = self.connections.of_ran_id(id) {
            self.let_go(connection, session, NO_WAY, ctx);
        } else {
            self.guest_lost_uplink(id, session, ctx);
        }
    }

    /// Who sends in a tunnel, and the tunnel from the UPF of the same session, which may have gone to
    /// another gNB. What the old gNB sends can come through the UPF.
    fn downlink(&self, link: Link, tunnel: Teid) -> Option<(Sender, Teid)> {
        if let Some((way, downlink)) = self.forwards.downlink_of(tunnel) {
            return (way == link).then_some((Sender::OldGnb, downlink));
        }
        let is_known = self.sessions.of_tunnel(tunnel).is_some() || self.forwards.is_away(tunnel);
        (link == Link::N3 && is_known).then_some((Sender::Upf, tunnel))
    }

    /// The same, if the session may have got another tunnel since. What comes in the old one or for it then goes to
    /// the phone like what the UPF sends in the new one, unless it still goes to another gNB.
    fn newest(
        &self,
        link: Link,
        tunnel: Teid,
        known: Option<(Sender, Teid)>,
        now: Time,
    ) -> Option<(Sender, Teid)> {
        let old = match known {
            Some((_, downlink)) => downlink,
            None if link == Link::N3 => tunnel,
            None => return None,
        };
        if self.sessions.of_tunnel(old).is_some() || self.forwards.is_away(old) {
            return known;
        }
        let new = self.forwards.replaced_by(old, now);
        new.map(|new| (Sender::Upf, new)).or(known)
    }

    /// Whether the phone of this tunnel is still on its way here.
    pub(crate) fn is_coming(&self, downlink: Teid) -> bool {
        let receiver = self.sessions.of_tunnel(downlink);
        receiver.is_some_and(|(id, _)| self.handovers.is_coming(id))
    }

    /// Whether the phone of this tunnel was a guest that is not here any more.
    fn has_gone(&self, downlink: Teid) -> bool {
        // Most gNBs have no guest, and this comes with each packet.
        if self.guests.is_empty() {
            return false;
        }
        let receiver = self.sessions.of_tunnel(downlink);
        receiver.is_some_and(|(id, _)| self.guests.has_gone(id))
    }

    /// Nothing more comes in a tunnel.
    fn end_tunnel(
        &mut self,
        sender: Sender,
        downlink: Teid,
        (packet, datagram): (&Packet<'_>, &TunnelDatagram),
        ctx: &mut Ctx<'_>,
    ) {
        ctx.emit(|| Event::TunnelEnded(packet.teid));
        match sender {
            Sender::Upf => {
                self.forward(downlink, packet, datagram, ctx);
                if !self.forwards.is_away(downlink) {
                    self.forwards.note_end(downlink, true);
                }
                self.stop_forwarding(downlink, ctx);
            }
            Sender::OldGnb => self.old_gnb_ends(downlink, packet, datagram, ctx),
        }
    }

    /// Something came in a tunnel that does not exist.
    fn refuse_packet(&self, from: (Link, NodeId), packet: &Packet<'_>, ctx: &mut Ctx<'_>) {
        // Ignored if the tunnel is gone (TS 29.281 §7.3.2.1).
        if packet.message == gtpu::Message::EndMarker {
            return;
        }
        ctx.emit(|| Event::PacketDropped(DropReason::UnknownTunnel));
        // Silent if the packet names no tunnel (TS 29.281 §7.3.1).
        if packet.teid != Teid(0) {
            let answer = Packet {
                teid: Teid(0),
                // It means nothing here (TS 29.281 §5.1), but has to be there.
                sequence: Some(0),
                container: None,
                message: gtpu::Message::ErrorIndication {
                    teid: packet.teid,
                    address: IpAddr::V4(self.config.n3_address),
                },
            };
            send_about_tunnels(from, &answer, ctx);
        }
    }

    /// A packet for the phone of this tunnel, whose turn it is.
    pub(crate) fn receive_for_phone(
        &mut self,
        downlink: Teid,
        packet: &Packet<'_>,
        datagram: &TunnelDatagram,
        ctx: &mut Ctx<'_>,
    ) {
        let gtpu::Message::Data(octets) = packet.message else {
            return;
        };
        let mut inner = IpPacket {
            octets: Vec::from(octets),
            stands_for: datagram.stands_for,
            departure: datagram.departure.clone(),
        };
        if self.forwards.is_away(downlink) {
            if !self.forward(downlink, packet, datagram, ctx) {
                let phone = self.sent_away(downlink);
                self.lose_between_gnbs(phone, inner.amount(), ctx);
            }
            return;
        }
        let Some((ran_id, session)) = self.sessions.of_tunnel(downlink) else {
            return;
        };
        let phone = self.connections.of_ran_id(ran_id).and_then(|it| it.phone);
        let phone = phone.or_else(|| self.guests.phone_of(ran_id));
        if self.keeps_for_new_gnb(ran_id, session, datagram) {
            return;
        }
        let Some(phone) = phone.filter(|_| !self.handovers.has_left(ran_id)) else {
            self.lose_between_gnbs(phone, inner.amount(), ctx);
            return;
        };
        // Without its flow, the gNB cannot know how to treat it on the radio.
        let data = self.sessions.get(ran_id, session);
        let flow = match (packet.container, data) {
            (Some(PduSessionContainer::Downlink(about)), Some(data)) => {
                Some(data.flow_for(about.qfi)).filter(|flow| data.has_flow(*flow))
            }
            _ => None,
        };
        let Some(flow) = flow else {
            ctx.emit(|| Event::PacketDropped(DropReason::UnknownFlow));
            return;
        };
        if self.keeps_packet(ran_id, session, datagram, ctx) {
            return;
        }
        let place = (ran_id, session, flow);
        let Some(amount) = self.keep_to_rate(place, Way::Downlink, inner.traffic(), ctx) else {
            return;
        };
        inner.stands_for = inner.stands_for.map(|all| all.first(amount));
        let downlink = Downlink::Data {
            session,
            flow,
            packet: inner,
        };
        ctx.send(phone, Message::Downlink(downlink));
        self.use_connection(ran_id, ctx);
    }

    /// Passes a message of the AMF on, or gives it back if the phone is not here any more. The AMF may
    /// not know that yet.
    pub(crate) fn send_nas(&self, connection: Connection, nas: NasPdu, ctx: &mut Ctx<'_>) {
        let is_here = !self.handovers.has_left(connection.ran_id);
        if let Some(phone) = connection.phone.filter(|_| is_here) {
            ctx.send(phone, Message::Downlink(Downlink::Nas(nas)));
        } else {
            self.report_not_delivered(connection, nas, ctx);
        }
    }

    /// The AMF decides what to do with a message that did not reach the phone (TS 38.413 §8.6.4).
    pub(crate) fn report_not_delivered(
        &self,
        connection: Connection,
        nas: NasPdu,
        ctx: &mut Ctx<'_>,
    ) {
        let ran_ue_id = connection.ran_id;
        let Some(amf_ue_id) = connection.amf_id else {
            return;
        };
        let cause = if self.handovers.has_left(ran_ue_id) {
            self.handovers.why_away(ran_ue_id)
        } else {
            CauseRadioNetwork::RadioConnectionWithUeLost
        };
        let message = NasNonDeliveryIndication {
            amf_ue_id,
            ran_ue_id,
            nas: Some(nas),
            cause: Some(Cause::RadioNetwork(cause)),
        };
        self.send_n2(message, ctx);
    }

    /// The phone left before this was sent. Packets go to its new gNB, if that one wants them (TS 38.300
    /// §9.2.3.2.3).
    pub(crate) fn take_back(&mut self, phone: NodeId, downlink: Downlink, ctx: &mut Ctx<'_>) {
        let (session, flow, packet) = match downlink {
            Downlink::Data {
                session,
                flow,
                packet,
            } => (session, flow, packet),
            Downlink::Nas(nas) => {
                if let Some(connection) = self.connections.of_phone(phone) {
                    self.report_not_delivered(connection, nas, ctx);
                }
                return;
            }
            // For anything else it is too late.
            _ => return,
        };
        let id = self.connections.of_phone(phone).map(|it| it.ran_id);
        let id = id.or_else(|| self.guests.id_of(phone));
        let data = id.and_then(|id| self.sessions.get(id, session));
        let tunnel = data.map(|data| data.downlink);
        let Some(tunnel) = tunnel.filter(|tunnel| self.forwards.is_away(*tunnel)) else {
            let connection = self.connections.of_phone(phone);
            if connection.is_some_and(|it| self.handovers.has_left(it.ran_id)) {
                self.lose_between_gnbs(Some(phone), packet.amount(), ctx);
            } else {
                ctx.emit(|| Event::PacketDropped(DropReason::NotSent));
            }
            return;
        };
        let in_tunnel = Packet {
            teid: tunnel,
            sequence: None,
            container: Some(PduSessionContainer::Downlink(gtpu::Downlink::new(flow))),
            message: gtpu::Message::Data(&packet.octets),
        };
        // It came in such a tunnel, so it is not too long.
        let octets = in_tunnel.encode().unwrap_or_default();
        let datagram = TunnelDatagram {
            octets,
            marking: None,
            stands_for: packet.stands_for,
            departure: packet.departure.clone(),
        };
        if !self.forward(tunnel, &in_tunnel, &datagram, ctx) {
            self.lose_between_gnbs(Some(phone), packet.amount(), ctx);
        }
    }
}

/// Who has packets for a phone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sender {
    /// The UPF, from a data network.
    Upf,
    /// The gNB that the phone left, or that had the session before.
    OldGnb,
}

/// Where tunnels go.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Link {
    /// To a UPF.
    N3,
    /// To another gNB.
    Xn,
}

impl Link {
    pub(crate) const fn message(self, datagram: TunnelDatagram) -> Message {
        match self {
            Self::N3 => Message::N3(datagram),
            Self::Xn => Message::XnU(datagram),
        }
    }
}

/// Sends a message that is not about user packets.
fn send_about_tunnels((link, to): (Link, NodeId), packet: &Packet<'_>, ctx: &mut Ctx<'_>) {
    // The gNB fills in every field that the encoder checks.
    if let Ok(octets) = packet.encode() {
        ctx.send(to, link.message(TunnelDatagram::new(octets)));
    }
}
