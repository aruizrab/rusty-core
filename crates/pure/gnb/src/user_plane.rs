//! Carries the packets of phones in tunnels to the UPF (TS 23.501 §5.7.1.5, TS 29.281).

use alloc::vec::Vec;
use core::net::IpAddr;

use rusty_core_codec::{
    gtpu::{self, Packet, PduSessionContainer},
    ngap::TunnelAddress,
    traffic::{IpPacket, TunnelDatagram},
};
use rusty_core_node::NodeId;
use rusty_core_types::{PduSessionId, Qfi, Teid};

use crate::{Ctx, DataSession, Downlink, DropReason, Event, Gnb, Message};

impl DataSession {
    fn has_flow(&self, flow: Qfi) -> bool {
        self.flows.iter().any(|it| it.id == flow)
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
        match self.put_in_tunnel(phone, session, flow, packet) {
            Ok((upf, datagram)) => {
                ctx.send(upf, Message::N3(datagram));
                if let Some(connection) = self.connections.of_phone(phone) {
                    self.use_connection(connection.ran_id, ctx);
                }
            }
            Err(reason) => ctx.emit(|| Event::PacketDropped(reason)),
        }
    }

    /// The datagram with a packet of a phone, and the UPF that gets it.
    fn put_in_tunnel(
        &self,
        phone: NodeId,
        session: PduSessionId,
        flow: Qfi,
        packet: &IpPacket,
    ) -> Result<(NodeId, TunnelDatagram), DropReason> {
        let mut sessions = self.data_sessions(phone);
        let found = sessions.find(|(id, _)| *id == session);
        let (_, session) = found.ok_or(DropReason::UnknownSession)?;
        if !session.has_flow(flow) {
            return Err(DropReason::UnknownFlow);
        }
        let upf = match session.uplink.address {
            TunnelAddress::V4(address) | TunnelAddress::Both(address, _) => {
                self.config.upfs.get(&address)
            }
            TunnelAddress::V6(_) => None,
        };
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
        };
        Ok((*upf.ok_or(DropReason::NoRoute)?, datagram))
    }

    /// A UPF sent something on N3.
    pub(crate) fn receive_from_upf(
        &mut self,
        upf: NodeId,
        datagram: &TunnelDatagram,
        ctx: &mut Ctx<'_>,
    ) {
        let packet = match Packet::decode(&datagram.octets) {
            Ok(packet) => packet,
            Err(error) => {
                ctx.emit(|| Event::UnreadableTunnelPacket(error));
                if let Some(answer) = error.answer(0) {
                    send_about_tunnels(upf, &answer, ctx);
                }
                return;
            }
        };
        match packet.message {
            gtpu::Message::Data(octets) => {
                let inner = IpPacket {
                    octets: Vec::from(octets),
                    stands_for: datagram.stands_for,
                };
                self.receive_for_phone(upf, packet.teid, packet.container, inner, ctx);
            }
            gtpu::Message::EchoRequest => {
                let answer = Packet {
                    teid: Teid(0),
                    // Always there, unless the UPF makes a mistake (TS 29.281 §5.1).
                    sequence: Some(packet.sequence.unwrap_or(0)),
                    container: None,
                    message: gtpu::Message::EchoResponse,
                };
                send_about_tunnels(upf, &answer, ctx);
            }
            gtpu::Message::ErrorIndication { teid, .. } => ctx.emit(|| Event::TunnelLost(teid)),
            // Ignored if the tunnel is gone (TS 29.281 §7.3.2.1).
            gtpu::Message::EndMarker => {
                if self.sessions.of_tunnel(packet.teid).is_some() {
                    ctx.emit(|| Event::TunnelEnded(packet.teid));
                }
            }
            gtpu::Message::EchoResponse | gtpu::Message::SupportedExtensionHeaders(_) => {
                ctx.emit(|| Event::Unexpected { from: upf });
            }
        }
    }

    fn receive_for_phone(
        &mut self,
        upf: NodeId,
        teid: Teid,
        container: Option<PduSessionContainer>,
        packet: IpPacket,
        ctx: &mut Ctx<'_>,
    ) {
        let receiver = self.sessions.of_tunnel(teid);
        let phone = receiver.and_then(|(ran_id, _)| self.connections.of_ran_id(ran_id)?.phone);
        if receiver.is_some_and(|(id, _)| phone.is_none() || self.handovers.has_left(id)) {
            if let Some(phone) = phone {
                let lost = self.lost_between_gnbs.entry(phone).or_default();
                *lost = lost.plus(packet.amount());
            }
            ctx.emit(|| Event::PacketDropped(DropReason::BetweenGnbs));
            return;
        }
        let receiver = receiver.and_then(|(ran_id, id)| {
            let mut sessions = self.sessions.of(ran_id);
            let (_, session) = sessions.find(|(other, _)| *other == id)?;
            Some((phone?, ran_id, id, session))
        });
        let Some((phone, ran_id, id, session)) = receiver else {
            ctx.emit(|| Event::PacketDropped(DropReason::UnknownTunnel));
            // Silent if the packet names no tunnel (TS 29.281 §7.3.1).
            if teid != Teid(0) {
                let answer = Packet {
                    teid: Teid(0),
                    // It means nothing here (TS 29.281 §5.1), but has to be there.
                    sequence: Some(0),
                    container: None,
                    message: gtpu::Message::ErrorIndication {
                        teid,
                        address: IpAddr::V4(self.config.n3_address),
                    },
                };
                send_about_tunnels(upf, &answer, ctx);
            }
            return;
        };
        // Without its flow, the gNB cannot know how to treat it on the radio.
        let is_known = matches!(
            container,
            Some(PduSessionContainer::Downlink(about)) if session.has_flow(about.qfi)
        );
        if !is_known {
            ctx.emit(|| Event::PacketDropped(DropReason::UnknownFlow));
            return;
        }
        let downlink = Downlink::Data {
            session: id,
            packet,
        };
        ctx.send(phone, Message::Downlink(downlink));
        self.use_connection(ran_id, ctx);
    }
}

/// Sends a message that is not about user packets.
fn send_about_tunnels(upf: NodeId, packet: &Packet<'_>, ctx: &mut Ctx<'_>) {
    // The gNB fills in every field that the encoder checks.
    if let Ok(octets) = packet.encode() {
        ctx.send(upf, Message::N3(TunnelDatagram::new(octets)));
    }
}
